//! # 时间线事实卡片（TS `src/services/ai/shared/timeline/`）
//!
//! 从已 remap 成 LCU participantId 的裁剪时间线生成七类事实卡片：对线 L、死亡 D、出装 I、加点 S、
//! 视野 V、团战 F、转折 T，统一编号、提取数字、按复盘模式选卡，并算每名玩家的队伍上下文。
//! 逐行复刻 TS，与 `scripts/parity/golden.eval.ts` 的 v2 黄金对拍。
//!
//! 子模块：
//! - `geometry`：时间格式、距离、插值位置、取帧（TS `geometry.ts`）
//! - `respawn`：复活时间估算、阵亡区间与队友处境（P2-F2，P3 落地）
//! - `labels`：阵营 / 区域 / 野怪 / 建筑 / 技能槽中文（TS `labels.ts`）
//! - `team_context`：队伍上下文（TS `teamContext.ts`）
//! - `lane` `death` `fight` `item` `skill` `vision` `turn`：七类卡片（TS `cards/*.ts`）
//!
//! 不移植：`rawWindow.ts`（无任何调用方）、`fetch.ts`（IO，留在 TS 到子项目 2）、`remap.ts`（P1 已在 `input.rs`）。
//!
//! `position_at`、`cluster_fights`、`lane_check_frame` 等辅助函数也是 `scoring/` 的依赖，保持 `pub`。
//! 入口 [`build_snapshot_timeline`] 在同一个 [`CardInput`] 上依次算卡片、队伍上下文、阵亡归责与时间线指标（TS `snapshot.timeline` 四段）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use self::death::build_death_cards;
use self::fight::build_fight_cards;
use self::item::build_item_cards;
use self::lane::build_lane_cards;
use self::skill::build_skill_cards;
use self::team_context::{build_team_context, PlayerTeamContext};
use self::turn::build_turn_cards;
use self::vision::build_vision_cards;
use super::input::MatchInput;
use super::js::js_sort_order;
use super::position::TeamPosition;
use super::scoring::death_attribution::{attribute_deaths, AttributedDeath};
use super::scoring::metrics::{timeline_metrics, TimelineMetricValues};
use super::snapshot::{MatchSnapshot, SnapshotPlayer};
use super::Fixes;
use crate::lcu::api::timeline::SlimTimeline;
pub mod death;
pub mod fight;
pub mod geometry;
pub mod item;
pub mod labels;
pub mod lane;
pub mod respawn;
pub mod skill;
pub mod team_context;
#[cfg(test)]
pub(crate) mod test_helpers;
pub mod turn;
pub mod vision;

/// 卡片类别（TS `CardKind`），序列化为小写
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum CardKind {
    Lane,
    Death,
    Item,
    Skill,
    Vision,
    Fight,
    Turn,
}

impl CardKind {
    /// 编号前缀（TS `PREFIX`）：L / D / I / S / V / F / T
    pub fn prefix(self) -> &'static str {
        match self {
            CardKind::Lane => "L",
            CardKind::Death => "D",
            CardKind::Item => "I",
            CardKind::Skill => "S",
            CardKind::Vision => "V",
            CardKind::Fight => "F",
            CardKind::Turn => "T",
        }
    }

    /// 团队级卡片（无"主人"，TS `TEAM_KINDS`）：团战与转折
    pub fn is_team(self) -> bool {
        matches!(self, CardKind::Fight | CardKind::Turn)
    }
}

/// 事实卡片（TS `TimelineCard`）：从时间线算好的一行事实，模型只能转述并用 `[id]` 引用。
///
/// - `id`: 前缀 + 序号，如 `D3`
/// - `subjects`: 涉及玩家；`subjects[0]` 是卡片"主人"（死者 / 出装者等），F / T 卡无主人语义
/// - `minute`: 事件分钟（浮点，排序用）
/// - `numbers`: `text` 中出现的全部数字（去重、按首次出现顺序）
/// - `weight`: 重要度，选卡排序用（越大越重要）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TimelineCard {
    pub id: String,
    pub kind: CardKind,
    pub subjects: Vec<i64>,
    pub minute: f64,
    pub text: String,
    pub numbers: Vec<f64>,
    pub weight: f64,
}

/// 提取器产物（TS `CardDraft`）：编号与数字由 `build_timeline_cards` 统一补
#[derive(Debug, Clone, PartialEq)]
pub struct CardDraft {
    pub kind: CardKind,
    pub subjects: Vec<i64>,
    pub minute: f64,
    pub text: String,
    pub weight: f64,
}

/// 卡片需要的玩家最小信息（TS `RosterPlayer`，快照玩家行的结构子集）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RosterPlayer {
    pub participant_id: i64,
    pub team_id: i64,
    pub team_position: TeamPosition,
    pub champion: String,
    pub name: String,
}

impl From<&SnapshotPlayer> for RosterPlayer {
    fn from(p: &SnapshotPlayer) -> Self {
        RosterPlayer {
            participant_id: p.participant_id,
            team_id: p.team_id,
            team_position: p.team_position,
            champion: p.champion.clone(),
            name: p.name.clone(),
        }
    }
}

/// 提取器输入（TS `CardInput`）
///
/// - `tl`: 已 remap 的裁剪时间线
/// - `roster`: 名册，顺序同快照 `players`
/// - `has_lanes` / `has_item_build`: 快照 `modeContext` 的同名字段
/// - `map_id`: 地图（11 召唤师峡谷 / 12 嚎哭深渊）
/// - `fixes`: 分阶段修复开关（生产 `Fixes::ALL`；P2-F2 只影响死亡卡文本，阵亡归责不看开关）
#[derive(Debug, Clone, PartialEq)]
pub struct CardInput {
    pub tl: SlimTimeline,
    pub roster: Vec<RosterPlayer>,
    pub has_lanes: bool,
    pub has_item_build: bool,
    pub map_id: i64,
    pub fixes: Fixes,
}

/// 整局复盘每位玩家保留的自有卡张数（TS `OVERVIEW_PER_PLAYER`）
const OVERVIEW_PER_PLAYER: usize = 1;
/// 两种模式都只保留 weight 最高的前 N 张团战卡（TS `MAX_FIGHT_CARDS`）
const MAX_FIGHT_CARDS: usize = 8;

/// TS `matchDetail/postprocess.ts` 的 `NUMBER_TOKEN`（`/\d[\d,]*(?:\.\d+)?/g`）
static NUMBER_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9][0-9,]*(?:\.[0-9]+)?").expect("NUMBER_TOKEN 是合法正则"));
/// TS `visibleCards` 里 winReason 的引用编号（`/\[([A-Z]\d+)\]/g`）
static WIN_REASON_CITATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([A-Z][0-9]+)\]").expect("WIN_REASON_CITATION 是合法正则"));

/// 提取文本中出现的全部数字（TS `extractNumbers`）：千分位逗号去掉后 `parseFloat`，
/// 有限值按首次出现顺序去重（JS `Set` 的插入序）。卡片 `numbers` 字段由它产出
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::timeline::extract_numbers;
/// assert_eq!(extract_numbers("gold 3,045 kp 75% 75%"), vec![3045.0, 75.0]);
/// ```
pub fn extract_numbers(text: &str) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for tok in NUMBER_TOKEN.find_iter(text) {
        let Ok(n) = tok.as_str().replace(',', "").parse::<f64>() else {
            continue;
        };
        if n.is_finite() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// 从时间线生成全部事实卡片（TS `buildTimelineCards`）。
///
/// 提取器顺序：转折、团战、死亡、出装、加点、对线、视野；按 minute 升序稳定排序（同分钟保持该顺序），
/// 每类按排序后的次序编号 `<前缀><n>`，`numbers` 由 [`extract_numbers`] 从 `text` 提取
pub fn build_timeline_cards(input: &CardInput) -> Vec<TimelineCard> {
    let mut drafts: Vec<CardDraft> = Vec::new();
    drafts.extend(build_turn_cards(input));
    drafts.extend(build_fight_cards(input));
    drafts.extend(build_death_cards(input));
    drafts.extend(build_item_cards(input));
    drafts.extend(build_skill_cards(input));
    drafts.extend(build_lane_cards(input));
    drafts.extend(build_vision_cards(input));
    // TS `.map((d, order) => ({ d, order })).sort((a, b) => a.d.minute - b.d.minute || a.order - b.order)`
    let mut ordered: Vec<(usize, CardDraft)> = drafts.into_iter().enumerate().collect();
    ordered.sort_by(|(ia, a), (ib, b)| js_sort_order(a.minute - b.minute).then_with(|| ia.cmp(ib)));
    let mut counters: HashMap<CardKind, usize> = HashMap::new();
    ordered
        .into_iter()
        .map(|(_, d)| {
            let counter = counters.entry(d.kind).or_insert(0);
            *counter += 1;
            let n = *counter;
            TimelineCard {
                id: format!("{}{n}", d.kind.prefix()),
                numbers: extract_numbers(&d.text),
                kind: d.kind,
                subjects: d.subjects,
                minute: d.minute,
                text: d.text,
                weight: d.weight,
            }
        })
        .collect()
}

/// 复盘模式（TS `'overview' | 'player'`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewMode {
    Overview,
    Player,
}

/// weight 最高的前 8 张团战卡 id（TS `topFightIds`：同权重取更早的，cards 本身按时间升序）
fn top_fight_ids(cards: &[TimelineCard]) -> HashSet<&str> {
    let mut fights: Vec<(usize, &TimelineCard)> = cards
        .iter()
        .enumerate()
        .filter(|(_, c)| c.kind == CardKind::Fight)
        .collect();
    fights.sort_by(|(ia, a), (ib, b)| js_sort_order(b.weight - a.weight).then_with(|| ia.cmp(ib)));
    fights
        .into_iter()
        .take(MAX_FIGHT_CARDS)
        .map(|(_, c)| c.id.as_str())
        .collect()
}

/// 按复盘模式挑卡（TS `selectCards`），结果保持 `cards` 原顺序。
///
/// - 整局（或单人但缺 `participant_id`）：全部 T + 前 8 张 F + 每位玩家按 weight 取前 1 张自有卡
/// - 单人：全部 T + 前 8 张 F + 该玩家全部自有卡（`subjects[0]` 为本人的非团队卡）
pub fn select_cards(
    cards: &[TimelineCard],
    mode: ReviewMode,
    participant_id: Option<i64>,
) -> Vec<&TimelineCard> {
    if let (ReviewMode::Player, Some(pid)) = (mode, participant_id) {
        let fights = top_fight_ids(cards);
        return cards
            .iter()
            .filter(|c| {
                c.kind == CardKind::Turn
                    || (c.kind == CardKind::Fight && fights.contains(c.id.as_str()))
                    || (!c.kind.is_team() && c.subjects.first() == Some(&pid))
            })
            .collect();
    }
    let fights = top_fight_ids(cards);
    let mut keep: HashSet<&str> = cards
        .iter()
        .filter(|c| c.kind == CardKind::Turn || fights.contains(c.id.as_str()))
        .map(|c| c.id.as_str())
        .collect();
    // TS `Map<owner, TimelineCard[]>`
    let mut by_owner: Vec<(i64, Vec<&TimelineCard>)> = Vec::new();
    for c in cards {
        if c.kind.is_team() || c.subjects.is_empty() {
            continue;
        }
        let owner = c.subjects[0];
        let found = by_owner.iter().position(|(o, _)| *o == owner);
        match found {
            Some(i) => by_owner[i].1.push(c),
            None => by_owner.push((owner, vec![c])),
        }
    }
    for (_, list) in &by_owner {
        let mut sorted = list.clone();
        sorted.sort_by(|a, b| js_sort_order(b.weight - a.weight));
        for c in sorted.iter().take(OVERVIEW_PER_PLAYER) {
            keep.insert(c.id.as_str());
        }
    }
    cards
        .iter()
        .filter(|c| keep.contains(c.id.as_str()))
        .collect()
}

/// 模型实际看到的卡片（TS `visibleCards`），按 `cards` 原顺序去重。
///
/// - 整局，或单人但缺 `participant_id`：整局选卡
/// - 单人：该玩家的单人选卡 ∪ `win_reason` 里 `[T1]` / `[F2]` 形式引用到的编号
pub fn visible_cards<'a>(
    cards: &'a [TimelineCard],
    mode: ReviewMode,
    participant_id: Option<i64>,
    win_reason: Option<&str>,
) -> Vec<&'a TimelineCard> {
    let (ReviewMode::Player, Some(pid)) = (mode, participant_id) else {
        let ids: HashSet<&str> = select_cards(cards, ReviewMode::Overview, None)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        return cards
            .iter()
            .filter(|c| ids.contains(c.id.as_str()))
            .collect();
    };
    let mut ids: HashSet<String> = select_cards(cards, ReviewMode::Player, Some(pid))
        .into_iter()
        .map(|c| c.id.clone())
        .collect();
    if let Some(w) = win_reason {
        for cap in WIN_REASON_CITATION.captures_iter(w) {
            ids.insert(cap[1].to_string());
        }
    }
    cards.iter().filter(|c| ids.contains(&c.id)).collect()
}

/// 渲染成 prompt 行（TS `renderCardLines`）：每张 `[D3] 文本`，换行分隔
pub fn render_card_lines<'a>(cards: impl IntoIterator<Item = &'a TimelineCard>) -> String {
    cards
        .into_iter()
        .map(|c| format!("[{}] {}", c.id, c.text))
        .collect::<Vec<_>>()
        .join("\n")
}

impl CardInput {
    /// TS `snapshot.ts` 的 `cardInput`：名册 = 快照 `players`（同序，已带 P1 的分路与显示名），
    /// `has_lanes` / `has_item_build` 取快照 `modeContext`，地图取快照 `mapId`（= `game.mapId`）
    pub fn from_snapshot(tl: &SlimTimeline, snapshot: &MatchSnapshot) -> Self {
        CardInput {
            tl: tl.clone(),
            roster: snapshot.players.iter().map(RosterPlayer::from).collect(),
            has_lanes: snapshot.mode_context.has_lanes,
            has_item_build: snapshot.mode_context.has_item_build,
            map_id: snapshot.map_id,
            fixes: Fixes::ALL,
        }
    }
}

/// TS `snapshot.timeline`：卡片、队伍上下文、阵亡归责、时间线指标
///
/// - `team_context` / `metrics`: participantId → …；序列化为以 pid 字符串为键的对象（同 TS `Record<number, …>`）
/// - `deaths`: 名册内玩家的每次阵亡，按事件时间顺序（评分用）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotTimeline {
    pub cards: Vec<TimelineCard>,
    pub team_context: BTreeMap<i64, PlayerTeamContext>,
    pub deaths: Vec<AttributedDeath>,
    pub metrics: BTreeMap<i64, TimelineMetricValues>,
}

/// 时间线段入口：由中立输入与 P1 快照组装卡片、队伍上下文、阵亡归责与时间线指标。
///
/// # 行为（与 TS `buildMatchSnapshot` 的 timeline 段一致）
/// 1. `input.timeline`（P1 已 remap）为空 → `None`
/// 2. 用 [`CardInput::from_snapshot`] 组装提取器输入，跑 [`build_timeline_cards`]
/// 3. 卡片为空 → `None`（TS `cardInput && timelineCards?.length ? … : undefined`）
/// 4. 否则在同一个 `CardInput` 上附上 [`build_team_context`]、`attribute_deaths` 与 `timeline_metrics`（时长取快照 `durationSeconds`）
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::{build_snapshot, build_snapshot_timeline, from_lcu, NameTable};
/// use rank_analysis_lib::match_analysis::input::LcuGame;
/// let game: LcuGame = serde_json::from_str(r#"{"gameId":1,"queueId":450,"gameMode":"ARAM"}"#).unwrap();
/// let input = from_lcu(&game, None, &NameTable::default(), None);
/// assert!(build_snapshot_timeline(&input, &build_snapshot(&input)).is_none());
/// ```
pub fn build_snapshot_timeline(
    input: &MatchInput,
    snapshot: &MatchSnapshot,
) -> Option<SnapshotTimeline> {
    build_snapshot_timeline_with(input, snapshot, Fixes::ALL)
}

/// 同 [`build_snapshot_timeline`]，修复开关由调用方给（对拍 / 复测专用）
pub fn build_snapshot_timeline_with(
    input: &MatchInput,
    snapshot: &MatchSnapshot,
    fixes: Fixes,
) -> Option<SnapshotTimeline> {
    let tl = input.timeline.as_ref()?;
    let mut card_input = CardInput::from_snapshot(tl, snapshot);
    card_input.fixes = fixes;
    let cards = build_timeline_cards(&card_input);
    if cards.is_empty() {
        return None;
    }
    let deaths = attribute_deaths(&card_input);
    let metrics = timeline_metrics(&card_input, &deaths, snapshot.duration_seconds);
    Some(SnapshotTimeline {
        team_context: build_team_context(&card_input),
        cards,
        deaths,
        metrics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::SlimEvent;
    use crate::match_analysis::timeline::test_helpers::{frame, input, roster, timeline};
    use serde_json::json;

    use crate::match_analysis::input::{from_lcu, LcuGame, MatchInput, NameTable};
    use crate::match_analysis::snapshot::build_snapshot;
    use crate::match_analysis::test_support::{
        make_scoring_game, merge_shallow, regression_fixture,
    };

    const RANKED: &str = include_str!(
        "../../../../src/services/ai/shared/timeline/__tests__/fixtures/ranked.slim.json"
    );
    const KIWI: &str = include_str!(
        "../../../../src/services/ai/shared/timeline/__tests__/fixtures/kiwi.slim.json"
    );

    /// TS `card(id, kind, subjects, weight = 1)`：minute 1、text 即 id、无数字
    fn card(id: &str, kind: CardKind, subjects: &[i64], weight: f64) -> TimelineCard {
        TimelineCard {
            id: id.to_string(),
            kind,
            subjects: subjects.to_vec(),
            minute: 1.0,
            text: id.to_string(),
            numbers: vec![],
            weight,
        }
    }

    fn ids(cards: Vec<&TimelineCard>) -> Vec<&str> {
        cards.into_iter().map(|c| c.id.as_str()).collect()
    }

    /// TS `selectCards` describe 里的 7 张卡
    fn sample() -> Vec<TimelineCard> {
        vec![
            card("T1", CardKind::Turn, &[], 1.0),
            card("F1", CardKind::Fight, &[1, 2], 1.0),
            card("F2", CardKind::Fight, &[6], 1.0),
            card("D1", CardKind::Death, &[1, 6], 3.0),
            card("D2", CardKind::Death, &[1, 7], 1.0),
            card("I1", CardKind::Item, &[1], 2.0),
            card("D3", CardKind::Death, &[6, 1], 1.0),
        ]
    }

    fn death_at(timestamp: i64, killer_id: i64, victim_id: i64) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting: vec![],
            x: 0,
            y: 0,
            bounty: 300,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    #[test]
    fn should_keep_all_turns_fights_and_top_1_per_owner_in_overview() {
        let cards = sample();
        assert_eq!(
            ids(select_cards(&cards, ReviewMode::Overview, None)),
            vec!["T1", "F1", "F2", "D1", "D3"]
        );
    }

    #[test]
    fn should_cap_fights_to_top_8_by_weight_ties_earlier_first_in_both_modes() {
        let weights = [1.0, 5.0, 2.0, 9.0, 2.0, 3.0, 3.0, 4.0, 8.0, 1.0, 1.0, 7.0];
        let fights: Vec<TimelineCard> = weights
            .iter()
            .enumerate()
            .map(|(i, &w)| card(&format!("F{}", i + 1), CardKind::Fight, &[1], w))
            .collect();
        // 权重降序：F4(9) F9(8) F12(7) F2(5) F8(4) F6(3) F7(3) 然后 F3/F5(2) 中取更早的 F3
        let expected = vec!["F2", "F3", "F4", "F6", "F7", "F8", "F9", "F12"];
        assert_eq!(
            ids(select_cards(&fights, ReviewMode::Overview, None)),
            expected
        );
        assert_eq!(
            ids(select_cards(&fights, ReviewMode::Player, Some(1))),
            expected
        );
    }

    #[test]
    fn should_keep_own_cards_all_turns_and_top_fights_for_player() {
        let cards = sample();
        assert_eq!(
            ids(select_cards(&cards, ReviewMode::Player, Some(1))),
            vec!["T1", "F1", "F2", "D1", "D2", "I1"]
        );
    }

    #[test]
    fn should_make_visible_overview_equal_the_overview_selection() {
        let cards = sample();
        assert_eq!(
            ids(visible_cards(&cards, ReviewMode::Overview, None, None)),
            ids(select_cards(&cards, ReviewMode::Overview, None))
        );
    }

    #[test]
    fn should_make_visible_player_only_the_player_selection() {
        // D3 只在整局选卡里（玩家 6 的最高权重卡），单人 prompt 里没有
        let cards = sample();
        let visible = ids(visible_cards(&cards, ReviewMode::Player, Some(1), None));
        assert_eq!(visible, vec!["T1", "F1", "F2", "D1", "D2", "I1"]);
        assert!(!visible.contains(&"D3"));
    }

    #[test]
    fn should_add_cards_cited_in_win_reason_for_player() {
        let cards = sample();
        let visible = ids(visible_cards(
            &cards,
            ReviewMode::Player,
            Some(1),
            Some("蓝方领先；[D3] 被引用，[T1] 经济转折。"),
        ));
        assert!(visible.contains(&"D3"));
        assert!(visible.contains(&"T1"));
        assert_eq!(visible, vec!["T1", "F1", "F2", "D1", "D2", "I1", "D3"]);
    }

    #[test]
    fn should_fall_back_to_overview_for_player_without_participant_id() {
        let cards = sample();
        assert_eq!(
            ids(visible_cards(&cards, ReviewMode::Player, None, None)),
            ids(select_cards(&cards, ReviewMode::Overview, None))
        );
    }

    #[test]
    fn should_render_one_line_per_card() {
        let c = card("D1", CardKind::Death, &[1], 1.0);
        assert_eq!(render_card_lines([&c]), "[D1] D1");
    }

    #[test]
    fn should_number_per_kind_chronologically_and_extract_numbers() {
        let cards = build_timeline_cards(&input(timeline(
            vec![],
            vec![death_at(120000, 7, 4), death_at(60000, 8, 5)],
        )));
        let deaths: Vec<&TimelineCard> =
            cards.iter().filter(|c| c.kind == CardKind::Death).collect();
        let pairs: Vec<(&str, i64)> = deaths
            .iter()
            .map(|c| (c.id.as_str(), c.subjects[0]))
            .collect();
        assert_eq!(pairs, vec![("D1", 5), ("D2", 4)]);
        assert!(deaths[0].numbers.contains(&1.0));
        assert!(deaths[0].numbers.contains(&0.0));
    }

    /// TS `it.each` 的两例共用断言
    fn assert_sane_cards(tl: SlimTimeline, has_lanes: bool, map_id: i64) {
        let cards = build_timeline_cards(&CardInput {
            tl,
            roster: roster(),
            has_lanes,
            has_item_build: true,
            map_id,
            fixes: Fixes::ALL,
        });
        let unique: HashSet<&str> = cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(unique.len(), cards.len());
        for kind in [CardKind::Death, CardKind::Fight, CardKind::Item] {
            assert!(cards.iter().any(|c| c.kind == kind), "缺 {kind:?} 卡");
        }
        assert!(cards
            .iter()
            .all(|c| !c.text.contains("NaN") && !c.text.contains("undefined")));
        assert!(cards
            .iter()
            .all(|c| c.subjects.iter().all(|s| (1..=10).contains(s))));
        if !has_lanes {
            assert!(!cards
                .iter()
                .any(|c| matches!(c.kind, CardKind::Lane | CardKind::Vision)));
        }
    }

    #[test]
    fn should_build_sane_cards_from_real_ranked_fixture() {
        assert_sane_cards(
            serde_json::from_str(RANKED).expect("ranked.slim.json 可解析为 SlimTimeline"),
            true,
            11,
        );
    }

    #[test]
    fn should_build_sane_cards_from_real_kiwi_fixture() {
        assert_sane_cards(
            serde_json::from_str(KIWI).expect("kiwi.slim.json 可解析为 SlimTimeline"),
            false,
            12,
        );
    }

    /// TS `postprocess.spec.ts`「提取整数/小数/千分位并去重」
    #[test]
    fn should_extract_integers_decimals_thousands_and_dedupe() {
        let s = extract_numbers("kda 1.78, dpm 930.5, gold 3,045, kp 75% 75%");
        for n in [1.78, 930.5, 3045.0, 75.0] {
            assert!(s.contains(&n), "{s:?} 缺 {n}");
        }
    }

    /// Rust 新增：去重保序，以及 JS 正则的边界（`\d` 只认 ASCII、`1,.5` → 1.5、前导零、尾随逗号）；期望值 node 实测
    #[test]
    fn should_extract_numbers_in_first_seen_order_like_js() {
        assert_eq!(
            extract_numbers("kda 1.78, dpm 930.5, gold 3,045, kp 75% 75%"),
            vec![1.78, 930.5, 3045.0, 75.0]
        );
        assert_eq!(
            extract_numbers("0:30 卡莎(玩家4) 最近队友约 1000 码｜10-20分钟 1,.5 05 ３"),
            vec![0.0, 30.0, 4.0, 1000.0, 10.0, 20.0, 1.5, 5.0]
        );
        assert!(extract_numbers("大招 未学").is_empty());
    }

    /// Rust 新增：同一分钟的卡片保持提取器顺序（转折→团战→死亡→出装→加点→对线→视野），编号按类各自递增。
    /// 给一帧 10 人站位：P2-F1 起帧里没出现的玩家不出视野卡
    #[test]
    fn should_keep_extractor_order_for_same_minute() {
        let cards = build_timeline_cards(&input(timeline(
            vec![frame(0, vec![])],
            vec![death_at(0, 7, 4)],
        )));
        let got: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            got,
            vec!["D1", "V1", "V2", "V3", "V4", "V5", "V6", "V7", "V8", "V9", "V10"]
        );
    }

    /// Rust 新增：卡片与名册的 serde 形状与 TS 一致
    #[test]
    fn should_serialize_card_types_like_ts() {
        let card = TimelineCard {
            id: "V1".to_string(),
            kind: CardKind::Vision,
            subjects: vec![5],
            minute: 0.0,
            text: "锤石 视野".to_string(),
            numbers: vec![],
            weight: 0.5,
        };
        assert_eq!(
            serde_json::to_value(&card).unwrap(),
            json!({ "id": "V1", "kind": "vision", "subjects": [5], "minute": 0.0,
                    "text": "锤石 视野", "numbers": [], "weight": 0.5 })
        );
        let r = RosterPlayer {
            participant_id: 4,
            team_id: 100,
            team_position: TeamPosition::Bottom,
            champion: "卡莎".to_string(),
            name: "玩家4".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({ "participantId": 4, "teamId": 100, "teamPosition": "BOTTOM",
                    "champion": "卡莎", "name": "玩家4" })
        );
        let prefixes: String = [
            CardKind::Lane,
            CardKind::Death,
            CardKind::Item,
            CardKind::Skill,
            CardKind::Vision,
            CardKind::Fight,
            CardKind::Turn,
        ]
        .iter()
        .map(|k| k.prefix())
        .collect();
        assert_eq!(prefixes, "LDISVFT");
        assert!(CardKind::Fight.is_team() && CardKind::Turn.is_team());
        assert!(!CardKind::Death.is_team());
    }

    /// 回归局 A → (中立输入, 快照)；`me_puuid` 取战绩查询对象（同 parity）
    fn regression_a(with_timeline: bool) -> (MatchInput, MatchSnapshot) {
        let (game, slim) = regression_fixture('a');
        let input = from_lcu(
            &game,
            with_timeline.then_some(&slim),
            &NameTable::default(),
            game.queried_puuid(),
        );
        let snapshot = build_snapshot(&input);
        (input, snapshot)
    }

    #[test]
    fn should_return_none_without_timeline() {
        let (input, snapshot) = regression_a(false);
        assert!(input.timeline.is_none());
        assert!(build_snapshot_timeline(&input, &snapshot).is_none());
    }

    #[test]
    fn should_take_roster_switches_and_map_from_snapshot() {
        let (input, snapshot) = regression_a(true);
        let tl = input.timeline.as_ref().expect("回归局 A 有时间线");
        let ci = CardInput::from_snapshot(tl, &snapshot);
        assert_eq!(&ci.tl, tl);
        assert_eq!(ci.roster.len(), snapshot.players.len());
        for (r, p) in ci.roster.iter().zip(&snapshot.players) {
            assert_eq!(
                (r.participant_id, r.team_id, r.team_position),
                (p.participant_id, p.team_id, p.team_position)
            );
            assert_eq!(
                (r.champion.as_str(), r.name.as_str()),
                (p.champion.as_str(), p.name.as_str())
            );
        }
        assert_eq!(ci.has_lanes, snapshot.mode_context.has_lanes);
        assert_eq!(ci.has_item_build, snapshot.mode_context.has_item_build);
        assert_eq!(ci.map_id, snapshot.map_id);
    }

    #[test]
    fn should_build_cards_and_team_context_for_regression_a() {
        let (input, snapshot) = regression_a(true);
        let out = build_snapshot_timeline(&input, &snapshot).expect("回归局 A 有卡片");
        let ci = CardInput::from_snapshot(input.timeline.as_ref().unwrap(), &snapshot);
        assert_eq!(out.cards, build_timeline_cards(&ci));
        assert_eq!(out.team_context, build_team_context(&ci));
        let mut pids: Vec<i64> = snapshot.players.iter().map(|p| p.participant_id).collect();
        pids.sort();
        assert_eq!(out.team_context.keys().copied().collect::<Vec<_>>(), pids);
        let unique: HashSet<&str> = out.cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(unique.len(), out.cards.len());
        let v = serde_json::to_value(&out).unwrap();
        assert!(
            v["cards"].is_array() && v["teamContext"]["4"].is_object(),
            "{}",
            v["teamContext"]
        );
    }

    #[test]
    fn should_return_none_when_no_card_is_produced() {
        // 大乱斗（无分路）+ 空时间线：无对线 / 视野卡，也无事件与物品 → TS 卡片数为 0，snapshot.timeline 为 undefined
        let mut game = make_scoring_game();
        merge_shallow(
            &mut game,
            json!({ "queueId": 450, "gameMode": "ARAM", "mapId": 12 }),
        );
        let game: LcuGame = serde_json::from_value(game).expect("构造对局可解析为 LcuGame");
        let empty = SlimTimeline {
            game_id: 1,
            frame_interval_ms: 60000,
            participants: vec![],
            frames: vec![],
            events: vec![],
            items: BTreeMap::new(),
            win_probability: None,
        };
        let input = from_lcu(&game, Some(&empty), &NameTable::default(), None);
        let snapshot = build_snapshot(&input);
        assert!(!snapshot.mode_context.has_lanes);
        assert!(input.timeline.is_some());
        assert!(build_snapshot_timeline(&input, &snapshot).is_none());
    }
}
