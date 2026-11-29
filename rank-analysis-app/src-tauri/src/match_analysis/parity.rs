//! # 对拍：预期差异登记表与黄金比对（只给 `examples/parity_check.rs` 与测试用，子项目 2 随 TS 一起删）
//!
//! 黄金文件由 `scripts/parity/golden.eval.ts` 用现有 TS 生成：
//! `{ version, kind: "lcu", name, input: { game, slim, championNames, spellNames, spellFallback },
//! expected: { snapshot, remappedTimeline, timelineCards, teamContext, cardSelection } }`。
//! v1 只有 `snapshot` / `remappedTimeline`；v2（P2）追加后三个键，由生成器在 P1-F1 / P1-F4 修复垫片下产出，
//! 所以 P1 修复在卡片层不需要登记项；卡片层自己的修复登记为 `P2-Fn`。两种版本都接受，v1 只比 P1 部分。
//! 唯一的比对前预处理是 P2-F1（摘掉 TS 给 remap 失配玩家出的全 0 视野卡，见 [`strip_p2_f1_cards`]）。
//!
//! 比对规则：数值 |差| ≤ [`NUM_TOLERANCE`]；字符串 / 布尔完全一致；数组等长且逐项按序比较；
//! 对象取键并集、缺键视同 `null`（TS `JSON.stringify` 会丢掉 undefined 字段）。
//! 任何差异先查登记表 [`EXPECTED_DIFFS`]，查不到即移植错误。

use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Value};

use super::input::{from_lcu, LcuGame, NameTable};
use super::snapshot::build_snapshot;
use super::timeline::geometry::fmt_time;
use super::timeline::{
    build_snapshot_timeline, extract_numbers, select_cards, ReviewMode, TimelineCard,
};
use crate::lcu::api::timeline::SlimTimeline;

/// 黄金格式版本（与 `scripts/parity/golden.eval.ts` 的 `GOLDEN_VERSION` 同步）
pub const GOLDEN_VERSION: u64 = 2;
/// 仍接受的最低版本：v1 黄金只比 P1 部分
pub const MIN_GOLDEN_VERSION: u64 = 1;
/// v2 黄金 `expected` 里 P2 追加的三个键（缺一即报错）
pub const P2_KEYS: [&str; 3] = ["timelineCards", "teamContext", "cardSelection"];
/// 数值对拍容差（绝对差）
pub const NUM_TOLERANCE: f64 = 1e-9;

/// 一条有意的行为差异登记。
///
/// - `paths`: 归一化字段路径（下标写 `[*]`），或以 `**` 结尾的前缀；一处修复可能落在多个字段上
/// - `queues`: 只放行这些队列的局；空切片表示不限队列（能限就限，免得吞掉别的队列的移植错误）
/// - `when`: 取值谓词（见 [`DiffValues`]）；有谓词时路径命中且谓词成立才算登记内，
///   只放行「修复本该产生的那种值变化」，同一字段的其他差异仍报错
/// - `test`: 覆盖此差异的测试名
/// - `affects_score`: 影响总分 / 标签时为 true，须附 106 条标注复测（一致率 ≥ 51%）
#[derive(Debug, Clone)]
pub struct ExpectedDiff {
    pub id: &'static str,
    pub paths: &'static [&'static str],
    pub queues: &'static [i64],
    pub when: Option<fn(&DiffValues<'_>) -> bool>,
    pub ts: &'static str,
    pub rust: &'static str,
    pub reason: &'static str,
    pub test: &'static str,
    pub affects_score: bool,
}

/// 登记谓词看到的一处差异的取值
///
/// - `expected` / `actual`: 该字段的 TS 值 / Rust 值
/// - `actual_parent`: Rust 输出里该字段所在的对象（如同一名玩家），供谓词对照兄弟字段；取不到为 `None`
/// - `cards`: 差异落在 `timelineCards[i].…` 之下时，TS（经 P2-F1 预处理）与 Rust 的第 i 张卡，供谓词对照整张卡；其他路径为 `None`
/// - `actual_roots`: Rust 侧各比对根（`snapshot` / `remappedTimeline` / …，后者与 TS 逐字段对拍过），供需要整局上下文（名册、帧）的谓词查；自建表测试可传空切片
#[derive(Debug, Clone, Copy)]
pub struct DiffValues<'a> {
    pub expected: &'a Value,
    pub actual: &'a Value,
    pub actual_parent: Option<&'a Value>,
    pub cards: Option<(&'a Value, &'a Value)>,
    pub actual_roots: &'a [(&'a str, &'a Value)],
}

/// 差异路径在某张卡之下（`timelineCards[i].…`）时，取 TS / Rust 的第 i 张卡；整卡路径与其他根为 `None`
fn card_pair<'a>(
    expected: &'a Value,
    actual: &'a Value,
    path: &str,
) -> Option<(&'a Value, &'a Value)> {
    let rest = path.strip_prefix("timelineCards[")?;
    let end = rest.find(']')?;
    if !rest[end + 1..].starts_with('.') {
        return None;
    }
    let i = rest[..end].parse::<usize>().ok()?;
    Some((expected.get(i)?, actual.get(i)?))
}

/// 按根名取比对根
fn root<'a>(roots: &[(&str, &'a Value)], name: &str) -> Option<&'a Value> {
    roots.iter().find(|(r, _)| *r == name).map(|(_, v)| *v)
}

impl ExpectedDiff {
    /// 该登记是否放行 `queue_id` 局里 `path` 处取值为 `values` 的差异
    pub fn covers(&self, path: &str, queue_id: i64, values: &DiffValues<'_>) -> bool {
        (self.queues.is_empty() || self.queues.contains(&queue_id))
            && self.paths.iter().any(|p| path_matches(p, path))
            && self.when.is_none_or(|f| f(values))
    }
}

/// P1-F3 谓词：TS 为 0 或 null（读了废弃字段），Rust 为数字，且等于同一玩家 Rust 的
/// `visionWardsBought`（该兄弟字段仍与 TS 直接比对，可作基准）
fn f3_zero_to_vision_wards_bought(v: &DiffValues<'_>) -> bool {
    let ts_zero = v.expected.is_null() || v.expected.as_f64() == Some(0.0);
    let sibling = v.actual_parent.map(|p| &p["visionWardsBought"]);
    ts_zero && v.actual.is_number() && sibling == Some(v.actual)
}

/// P1-F4 谓词：TS 拼名 `gameName#tagLine` 的某一段缺失（空串或整段 `undefined`），
/// 且 Rust 给出的正是规则对应的兜底名。
///
/// - TS 为 `g#` / `g#undefined`（g 非空且不是 `undefined`）→ Rust 必须恰为 `g`
/// - TS 以 `#` / `undefined#` 开头（含 `#`、`undefined#undefined`）→ Rust 走 summonerName / 未知玩家，
///   不得含 `#` 或 `undefined`
///
/// `undefined` 只按整段匹配，名字里恰好含 "undefined" 的真实玩家不会被放行。
fn f4_display_name_fallback(v: &DiffValues<'_>) -> bool {
    let (Some(ts), Some(rust)) = (v.expected.as_str(), v.actual.as_str()) else {
        return false;
    };
    let Some((game_name, tag_line)) = ts.split_once('#') else {
        return false;
    };
    let missing = |s: &str| s.is_empty() || s == "undefined";
    if !missing(game_name) {
        missing(tag_line) && rust == game_name
    } else {
        !rust.contains('#') && !rust.contains("undefined")
    }
}

/// 视野卡分桶宽度（毫秒），同 `timeline::vision` 的 `BUCKET_MS`
const VISION_BUCKET_MS: f64 = 600000.0;

/// P2-F1 谓词：差异是「TS 有、Rust 无」的一整张卡（Rust 侧为 `null`，由 [`strip_p2_f1_cards`] 产生），且
///
/// - 卡是视野卡：kind `vision`、subjects 恰为一名玩家、minute 0、weight 0.5
/// - 该玩家在 Rust 快照名册里，且在 remap 后时间线的任何帧里都没出现（remap 失配）
/// - 文本恰为该玩家的全 0 视野卡（英雄名取名册、分桶数按末帧时间与 TS 同式重算）
fn p2_f1_vision_card_of_unmapped_player(v: &DiffValues<'_>) -> bool {
    let card = v.expected;
    if !v.actual.is_null()
        || card["kind"] != "vision"
        || card["minute"].as_f64() != Some(0.0)
        || card["weight"].as_f64() != Some(0.5)
    {
        return false;
    }
    let Some(pid) = card["subjects"]
        .as_array()
        .filter(|s| s.len() == 1)
        .and_then(|s| s[0].as_i64())
    else {
        return false;
    };
    let (Some(snapshot), Some(tl)) = (
        root(v.actual_roots, "snapshot"),
        root(v.actual_roots, "remappedTimeline"),
    ) else {
        return false;
    };
    let Some(player) = snapshot["players"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["participantId"].as_i64() == Some(pid)))
    else {
        return false;
    };
    let Some(frames) = tl["frames"].as_array() else {
        return false;
    };
    let has_pid = |f: &Value| {
        f["players"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|p| p["participantId"].as_i64() == Some(pid)))
    };
    if frames.iter().any(has_pid) {
        return false;
    }
    let last_ts = frames
        .last()
        .and_then(|f| f["timestamp"].as_f64())
        .unwrap_or(0.0);
    let buckets = 1_i64.max((last_ts / VISION_BUCKET_MS).ceil() as i64);
    let zeros: Vec<String> = (0..buckets)
        .map(|i| format!("{}-{}分钟 插眼0 排眼0", i * 10, (i + 1) * 10))
        .collect();
    let champion = player["champion"].as_str().unwrap_or_default();
    card["text"].as_str() == Some(format!("{champion} 视野｜{}｜真眼 0", zeros.join("｜")).as_str())
}

/// P2-F1 比对前预处理：从 TS 卡片里摘掉满足 [`p2_f1_vision_card_of_unmapped_player`] 的卡，
/// 每张记一处差异（路径 `timelineCards[<TS 原下标>]`、Rust 侧 `null`，随后照常经登记表判定）。
///
/// 有卡被摘时，按 TS 编号规则（每类按排序后次序 `V<n>`，摘卡不改变其余卡的先后）把剩余视野卡重编号，
/// 并对 TS `cardSelection` 做同样的改名、删掉被摘卡的 id。只摘卡、不改其余卡的任何字段；
/// 若 TS 选卡在没有这张卡时本该不同（重编号推不出的变化），会照常以登记表外差异暴露
fn strip_p2_f1_cards(
    cards: &mut Value,
    selection: &mut Value,
    actual_roots: &[(&str, &Value)],
) -> Vec<Diff> {
    let Some(list) = cards.as_array_mut() else {
        return Vec::new();
    };
    let mut removed: Vec<Diff> = Vec::new();
    let mut kept: Vec<Value> = Vec::new();
    for (i, card) in std::mem::take(list).into_iter().enumerate() {
        let values = DiffValues {
            expected: &card,
            actual: &Value::Null,
            actual_parent: None,
            cards: None,
            actual_roots,
        };
        if p2_f1_vision_card_of_unmapped_player(&values) {
            removed.push(Diff {
                path: format!("timelineCards[{i}]"),
                expected: card,
                actual: Value::Null,
                registered: None,
            });
        } else {
            kept.push(card);
        }
    }
    if removed.is_empty() {
        *list = kept;
        return removed;
    }
    let removed_ids: BTreeSet<String> = removed
        .iter()
        .filter_map(|d| d.expected["id"].as_str().map(str::to_string))
        .collect();
    let mut renamed: HashMap<String, String> = HashMap::new();
    let mut n = 0;
    for card in kept.iter_mut().filter(|c| c["kind"] == "vision") {
        n += 1;
        let new_id = format!("V{n}");
        if let Some(old) = card["id"].as_str() {
            renamed.insert(old.to_string(), new_id.clone());
        }
        card["id"] = Value::from(new_id);
    }
    *list = kept;
    let rewrite = |ids: &mut Value| {
        if let Some(arr) = ids.as_array_mut() {
            *arr = std::mem::take(arr)
                .into_iter()
                .filter(|id| id.as_str().is_none_or(|s| !removed_ids.contains(s)))
                .map(|id| match id.as_str().and_then(|s| renamed.get(s)) {
                    Some(new_id) => Value::from(new_id.as_str()),
                    None => id,
                })
                .collect();
        }
    };
    if !selection.is_object() {
        return removed;
    }
    rewrite(&mut selection["overview"]);
    if let Some(players) = selection.get_mut("players").and_then(Value::as_object_mut) {
        players.values_mut().for_each(rewrite);
    }
    removed
}

/// 卡片的 `numbers` 是否恰为其 `text` 的 [`extract_numbers`]（数字由文本派生，文本差异核过后数字差异随之可解释）
fn numbers_match_text(card: &Value) -> bool {
    let (Some(text), Some(numbers)) = (card["text"].as_str(), card["numbers"].as_array()) else {
        return false;
    };
    let got: Vec<Option<f64>> = numbers.iter().map(Value::as_f64).collect();
    let want: Vec<Option<f64>> = extract_numbers(text).into_iter().map(Some).collect();
    got == want
}

/// 两段卡片文本按 `｜` 切开后段数相同、恰有一段不同时，返回该段的 (TS, Rust)
fn single_differing_segment<'a>(ts: &'a str, rust: &'a str) -> Option<(&'a str, &'a str)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (ts.split('｜').collect(), rust.split('｜').collect());
    if a.len() != b.len() {
        return None;
    }
    let mut differing = a.iter().zip(&b).filter(|(x, y)| x != y);
    let only = differing.next()?;
    differing.next().is_none().then_some((*only.0, *only.1))
}

/// 死亡卡「最近队友」片段：`最近队友约 <N> 码`（N 为 100 的整数倍）→ `Some(Some(N))`，`队友位置未知` → `Some(None)`，
/// 其他文本 → `None`
fn parse_nearest_ally_segment(seg: &str) -> Option<Option<u64>> {
    if seg == "队友位置未知" {
        return Some(None);
    }
    let n = seg.strip_prefix("最近队友约 ")?.strip_suffix(" 码")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = n.parse().ok()?;
    n.is_multiple_of(100).then_some(Some(n))
}

/// P2-F2 谓词（死亡卡 `text` / `numbers`）：TS 与 Rust 都是死亡卡，文本只在「最近队友」那一段不同，
/// 且 Rust 的距离更远或变成 `队友位置未知`（跳过阵亡队友只会让最近距离变大）；两侧 `numbers` 都恰由各自文本派生
fn p2_f2_nearest_ally_skips_dead(v: &DiffValues<'_>) -> bool {
    let Some((ts_card, rust_card)) = v.cards else {
        return false;
    };
    if ts_card["kind"] != "death" || rust_card["kind"] != "death" {
        return false;
    }
    let (Some(ts), Some(rust)) = (ts_card["text"].as_str(), rust_card["text"].as_str()) else {
        return false;
    };
    let Some((ts_seg, rust_seg)) = single_differing_segment(ts, rust) else {
        return false;
    };
    let farther = match (
        parse_nearest_ally_segment(ts_seg),
        parse_nearest_ally_segment(rust_seg),
    ) {
        (Some(Some(t)), Some(Some(r))) => r > t,
        (Some(Some(_)), Some(None)) => true,
        _ => false,
    };
    farther && numbers_match_text(ts_card) && numbers_match_text(rust_card)
}

/// 转折卡文本的取值（`{from}-{to} 经济转折：{lead} → {lead}（{方} +N）｜期间：…`）
///
/// - `from` / `to`: `m:ss` 原文
/// - `start` / `end` / `delta`: 带符号经济差（蓝方领先为正）；`delta` 按 TS 规则 `delta > 0 ? 蓝方 : 红方` 还原符号
/// - `during`: `期间：` 之后的原文
#[derive(Debug, PartialEq)]
struct TurnText<'a> {
    from: &'a str,
    to: &'a str,
    start: i64,
    end: i64,
    delta: i64,
    during: &'a str,
}

/// TS `lead` 的逆：`持平` → 0，`蓝方领先 N` → N，`红方领先 N` → -N（N 为正整数）
fn parse_lead(s: &str) -> Option<i64> {
    if s == "持平" {
        return Some(0);
    }
    let positive = |n: &str| n.parse::<i64>().ok().filter(|v| *v > 0);
    if let Some(n) = s.strip_prefix("蓝方领先 ") {
        return positive(n);
    }
    positive(s.strip_prefix("红方领先 ")?).map(|v| -v)
}

/// 解析转折卡文本；格式不符为 `None`
fn parse_turn_text(text: &str) -> Option<TurnText<'_>> {
    let (head, during) = text.split_once("｜期间：")?;
    let (range, swing) = head.split_once(" 经济转折：")?;
    let (from, to) = range.split_once('-')?;
    let (leads, side) = swing.strip_suffix('）')?.split_once('（')?;
    let (start, end) = leads.split_once(" → ")?;
    let (side, abs) = side.split_once(" +")?;
    let abs: i64 = abs.parse().ok().filter(|v| *v >= 0)?;
    let delta = match side {
        "蓝方" if abs > 0 => abs,
        "红方" => -abs,
        _ => return None,
    };
    Some(TurnText {
        from,
        to,
        start: parse_lead(start)?,
        end: parse_lead(end)?,
        delta,
        during,
    })
}

/// P2-F3 谓词（转折卡 `text` / `numbers`）：TS 与 Rust 都是转折卡、时间窗与「期间」原文相同，且两侧经济差
/// 恰为各自口径在该窗口首尾两帧（Rust remap 后时间线，已与 TS 对拍）上的取值：
///
/// - TS 口径：帧内每人按名册查队伍，蓝方 +、其余（含名册外 pid）−
/// - Rust 口径：名册外 pid 不计；两口径之差恰为名册外玩家的经济（一倍，不是两倍：TS 只是把它记进红方）
///
/// 名册外玩家改变了 TS 选中的窗口时（卡片增减、时间窗不同）不放行，以登记表外差异暴露
fn p2_f3_turn_ignores_unrostered(v: &DiffValues<'_>) -> bool {
    let Some((ts_card, rust_card)) = v.cards else {
        return false;
    };
    if ts_card["kind"] != "turn" || rust_card["kind"] != "turn" {
        return false;
    }
    let (Some(ts), Some(rust)) = (
        ts_card["text"].as_str().and_then(parse_turn_text),
        rust_card["text"].as_str().and_then(parse_turn_text),
    ) else {
        return false;
    };
    if (ts.from, ts.to, ts.during) != (rust.from, rust.to, rust.during)
        || ts.delta != ts.end - ts.start
        || rust.delta != rust.end - rust.start
    {
        return false;
    }
    let (Some(snapshot), Some(tl)) = (
        root(v.actual_roots, "snapshot"),
        root(v.actual_roots, "remappedTimeline"),
    ) else {
        return false;
    };
    let (Some(players), Some(frames)) = (snapshot["players"].as_array(), tl["frames"].as_array())
    else {
        return false;
    };
    let team_of: HashMap<i64, i64> = players
        .iter()
        .filter_map(|p| Some((p["participantId"].as_i64()?, p["teamId"].as_i64()?)))
        .collect();
    // (TS 口径, Rust 口径)；帧数据不全时为 None
    let diffs_at = |f: &Value| -> Option<(i64, i64)> {
        let (mut ts_sum, mut rust_sum) = (0, 0);
        for p in f["players"].as_array()? {
            let gold = p["totalGold"].as_i64()?;
            let team = team_of.get(&p["participantId"].as_i64()?);
            ts_sum += if team == Some(&100) { gold } else { -gold };
            rust_sum += match team {
                Some(100) => gold,
                Some(_) => -gold,
                None => 0,
            };
        }
        Some((ts_sum, rust_sum))
    };
    let Some(i) = frames
        .iter()
        .position(|f| f["timestamp"].as_f64().map(fmt_time).as_deref() == Some(rust.from))
    else {
        return false;
    };
    let Some(last) = frames.get(i + 2) else {
        return false;
    };
    if last["timestamp"].as_f64().map(fmt_time).as_deref() != Some(rust.to) {
        return false;
    }
    let (Some((ts_start, rust_start)), Some((ts_end, rust_end))) =
        (diffs_at(&frames[i]), diffs_at(last))
    else {
        return false;
    };
    (ts.start, ts.end, rust.start, rust.end) == (ts_start, ts_end, rust_start, rust_end)
        && numbers_match_text(ts_card)
        && numbers_match_text(rust_card)
}

/// 按差异路径（如 `snapshot.players[3].kda`）取其父对象；`roots` 给出各根名对应的值
fn parent_of<'a>(roots: &[(&str, &'a Value)], path: &str) -> Option<&'a Value> {
    let parent = &path[..path.rfind('.')?];
    let root_len = parent.find(['.', '[']).unwrap_or(parent.len());
    let (_, mut cur) = roots.iter().find(|(r, _)| *r == &parent[..root_len])?;
    let mut rest = &parent[root_len..];
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('[') {
            let end = r.find(']')?;
            cur = cur.get(r[..end].parse::<usize>().ok()?)?;
            rest = &r[end + 1..];
        } else {
            let r = rest.strip_prefix('.')?;
            let end = r.find(['.', '[']).unwrap_or(r.len());
            cur = cur.get(&r[..end])?;
            rest = &r[end..];
        }
    }
    Some(cur)
}

/// 预期差异登记表：经用户批准的 TS 疑似问题修复（编号 `P1-Fn`，Task 12）。
/// 表外的一切不一致都是移植错误。
///
/// P1-F2（isMe 按 puuid）**故意不登记**：对拍的 `me_puuid` 取输入里的战绩查询对象，与 TS 的
/// `currentPlayerKey` 是同一人，A/B 与本人 50 局 isMe 零差异；只有改名 / 显示名撞车局会分歧，
/// 那种局出现时应作为登记表外差异暴露、由人判断，而不是被路径放行吞掉。行为由单测
/// `input::tests::should_mark_me_by_puuid_when_renamed` 覆盖。
pub const EXPECTED_DIFFS: &[ExpectedDiff] = &[ExpectedDiff {
    id: "P1-F1",
    paths: &[
        "snapshot.modeContext.kind",
        "snapshot.modeContext.description",
        "snapshot.modeContext.hasLanes",
        "snapshot.modeContext.championAssignment",
        "snapshot.players[*].teamPosition",
        "snapshot.players[*].vsLaneOpponent",
        "snapshot.teams[*].players[*].teamPosition",
        "snapshot.teams[*].players[*].vsLaneOpponent",
    ],
    queues: &[400],
    when: None,
    ts: "队列 400（普通征召）不在 RANKED_QUEUE_IDS，兜底成大乱斗：kind=aram、hasLanes=false、\
         championAssignment=random-with-bench，分路走推断、vsLaneOpponent 恒为 null",
    rust:
        "400 与 420/440 同为有分路的排位类：kind=ranked、hasLanes=true、championAssignment=pick，\
           分路走选秀槽位（position.rs 已把 400 列为槽位队列），有对位差值",
    reason: "400 是有 BP、有分路的征召模式；TS 两处口径矛盾，槽位分路与对位差值在 400 永远不生效。\
             会改变 400 局的评分口径，标注复测：P3（评分进 Rust 后执行）",
    test: "mode::tests::should_classify_400_as_ranked_with_lanes, \
           snapshot::tests::should_assign_slot_positions_for_normal_draft_400, \
           parity::tests::should_match_ts_golden_regression_a_queue_400",
    affects_score: true,
}, ExpectedDiff {
    id: "P1-F3",
    paths: &[
        "snapshot.players[*].controlWardsPlaced",
        "snapshot.teams[*].players[*].controlWardsPlaced",
    ],
    queues: &[],
    when: Some(f3_zero_to_vision_wards_bought),
    ts: "controlWardsPlaced = stats.sightWardsBoughtInGame ?? null（已废弃字段，原始 LCU 战绩里恒为 0）",
    rust: "controlWardsPlaced = stats.visionWardsBoughtInGame（真眼购买数）；app 的 Game 不带该字段时仍为 null",
    reason: "回归局 A/B 共 20 人 sightWardsBoughtInGame 全为 0；visionWardsBoughtInGame 16 人非 0，\
             20 人中 16 人与时间线 ITEM_PURCHASED itemId 2055（真眼）次数相等，不等的 4 人都是辅助位且 LCU 数更大。\
             快照字段不进评分（评分的真眼指标取时间线 WARD_PLACED）",
    test: "snapshot::tests::should_read_control_wards_from_vision_wards_bought, \
           parity::tests::should_require_control_wards_to_match_rust_vision_wards_bought, \
           parity::tests::should_flag_control_ward_mutation_outside_predicate, \
           parity::tests::should_match_ts_golden_regression_a, \
           parity::tests::should_match_ts_golden_regression_b, \
           parity::tests::should_match_ts_golden_regression_a_queue_400, \
           parity::tests::should_match_ts_golden_regression_a_missing_names",
    affects_score: false,
}, ExpectedDiff {
    id: "P1-F4",
    paths: &[
        "snapshot.players[*].name",
        "snapshot.teams[*].players[*].name",
        "snapshot.players[*].vsLaneOpponent.opponentName",
        "snapshot.teams[*].players[*].vsLaneOpponent.opponentName",
    ],
    queues: &[],
    when: Some(f4_display_name_fallback),
    ts: "`${gameName}#${tagLine}`：缺字段拼出 \"undefined#undefined\" / \"甲#undefined\"，缺 player 抛错",
    rust: "gameName#tagLine → gameName → summonerName → 未知玩家（空串视同缺失）；缺整条身份仍为 玩家<pid>；\
           本人键 currentPlayerKey 用同一规则",
    reason: "显示名会进 AI 提示词与界面，不能出现 undefined。只有缺名局会出差异（真实国服数据极少）。\
             isMe 不登记：有 puuid 时按 puuid 判定、与显示名无关；无 puuid 时本人键与显示名同规则，\
             isMe 若因此变化会作为登记表外差异暴露",
    test: "input::tests::should_build_display_name_with_fallbacks, \
           input::tests::should_name_missing_player_and_missing_identity, \
           input::tests::should_mark_me_when_tag_line_missing, \
           parity::tests::should_accept_only_rule_shaped_display_name_fallbacks, \
           parity::tests::should_match_ts_golden_regression_a_missing_names, \
           parity::tests::should_match_ts_golden_regression_a_app_blank_names",
    affects_score: false,
}, ExpectedDiff {
    id: "P2-F1",
    // 整卡缺失：由 strip_p2_f1_cards 在比对前摘卡产生，路径是整张卡（diff_json 自身从不产出这种路径）
    paths: &["timelineCards[*]"],
    queues: &[],
    when: Some(p2_f1_vision_card_of_unmapped_player),
    ts: "名册里每人一张视野卡；remap 失配的玩家（帧里一次都没出现、事件记成 0）也出一张全 0 卡",
    rust: "帧里一次都没出现的玩家不出视野卡；比对前从 TS 卡片里摘掉这张卡，剩余视野卡与选卡按 TS 编号规则重编号",
    reason: "全 0 视野卡会被模型读成「全场没插眼」，而实际是数据对不上。真实语料 0 处命中（puuid 失配极少），\
             由 TS 实生成的失配变体黄金覆盖。只影响卡片文本，不进评分",
    test: "timeline::vision::tests::should_skip_vision_card_for_player_without_frames, \
           parity::tests::should_match_ts_golden_regression_a_remap_miss, \
           parity::tests::should_strip_only_all_zero_vision_card_of_unmapped_player, \
           parity::tests::should_flag_vision_card_kept_for_unmapped_player",
    affects_score: false,
}, ExpectedDiff {
    id: "P2-F2",
    paths: &[
        "timelineCards[*].text",
        "timelineCards[*].numbers[*]",
        "timelineCards[*].numbers.length",
    ],
    queues: &[],
    when: Some(p2_f2_nearest_ally_skips_dead),
    ts: "最近队友取同队所有其他人在阵亡时刻的插值位置；阵亡队友的帧坐标停在倒地处，会被当成「就在身边」",
    rust: "跳过受害者阵亡前 30 秒内（含同一时刻）被击杀过的队友（与队伍上下文「队友先倒」同一窗口）；\
           全部队友都被跳过时为「队友位置未知」",
    reason: "时间线没有复活事件，阵亡玩家的帧坐标停在倒地处，「下一帧出现在泉水」推不出复活时刻（见 death.rs \
             DEAD_WINDOW_MS 的实测）。死亡卡文本不进评分；但 P3 阵亡归责（isolated 判定）复用 \
             nearest_ally_distance，P3 须用 106 条标注复测（一致率不低于现状）",
    test: "timeline::death::tests::should_skip_dead_teammates_when_finding_nearest_ally, \
           parity::tests::should_accept_only_farther_nearest_ally_segment, \
           parity::tests::should_flag_death_text_mutation_outside_nearest_ally, \
           parity::tests::should_match_ts_golden_regression_{a,b,a_queue_400,a_missing_names,a_app_blank_names,a_remap_miss}",
    affects_score: false,
}, ExpectedDiff {
    id: "P2-F3",
    paths: &[
        "timelineCards[*].text",
        "timelineCards[*].numbers[*]",
        "timelineCards[*].numbers.length",
    ],
    queues: &[],
    when: Some(p2_f3_turn_ignores_unrostered),
    ts: "经济差逐帧求和时按名册查队伍，查不到队伍的 participantId（名册外）记进红方（`teamOf.get(pid) === 100 ? + : -`）",
    rust: "名册外的 participantId 两边都不计；名册内非蓝方仍记红方（同 TS）",
    reason: "名册外玩家不属于任何一方，记进红方会凭空制造经济摆动。LCU 路径 remap 会丢掉对不上的帧玩家，             正常语料 0 处命中（SGP 路径不 remap，SUMMARY 缺人时可能出现）。只登记两侧选中同一窗口、仅经济差数值不同的卡；             名册外玩家改变了窗口选择时以登记表外差异暴露。转折卡不进评分",
    test: "timeline::turn::tests::should_ignore_frame_players_missing_from_roster,            parity::tests::should_accept_only_unrostered_gold_shift_in_turn_card,            parity::tests::should_parse_turn_card_text",
    affects_score: false,
}];

/// 差异示例里该路径的取值是否含个人信息（名字 / puuid），须脱敏后再打印
///
/// 命中规则：路径以 `.name` / `.opponentName` 结尾，或最后一段（去掉下标）含 `Name` / `puuid`（不分大小写）；
/// 或在 `timelineCards` 下且取值可能含卡片文本（死亡卡写玩家名）：`timelineCards` 本身、`.text`、以 `]` 结尾的整元素
pub fn is_sensitive_path(path: &str) -> bool {
    let last = path.rsplit('.').next().unwrap_or(path);
    let last = last.split('[').next().unwrap_or(last).to_lowercase();
    let card_text = path.starts_with("timelineCards")
        && (path == "timelineCards" || path.ends_with(".text") || path.ends_with(']'));
    path.ends_with(".name")
        || path.ends_with(".opponentName")
        || last.contains("name")
        || last.contains("puuid")
        || card_text
}

/// 一处差异；`registered` 为命中的登记编号
#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    pub path: String,
    pub expected: Value,
    pub actual: Value,
    pub registered: Option<&'static str>,
}

/// 一局的比对结果
///
/// - `timeline_cards`: v2 黄金里比对过的 TS 卡片张数；v1 黄金或 TS 无卡片（`null`）时为 `None`
#[derive(Debug, Clone, PartialEq)]
pub struct GoldenReport {
    pub name: String,
    pub diffs: Vec<Diff>,
    pub timeline_cards: Option<usize>,
}

impl GoldenReport {
    /// 登记表外的差异
    pub fn unregistered(&self) -> impl Iterator<Item = &Diff> + '_ {
        self.diffs.iter().filter(|d| d.registered.is_none())
    }
}

/// 把路径里的数组下标归一成 `[*]`：`players[3].kda` → `players[*].kda`
pub fn normalize_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut in_index = false;
    for ch in path.chars() {
        match ch {
            '[' => {
                in_index = true;
                out.push_str("[*");
            }
            ']' => {
                in_index = false;
                out.push(']');
            }
            _ if in_index => {}
            _ => out.push(ch),
        }
    }
    out
}

/// 登记路径匹配：归一化后相等，或模式以 `**` 结尾且为前缀。
///
/// 前缀必须落在路径段边界上：前缀以 `.` 结尾直接算；以 `]` 结尾时，其后须是结尾、`.` 或 `[`。
/// 因此 `snapshot.players**` 这种写法永远匹配不到 `snapshot.playersX`（并且
/// [`validate_pattern`] 也会拒绝它）。
pub fn path_matches(pattern: &str, path: &str) -> bool {
    let normalized = normalize_path(path);
    match pattern.strip_suffix("**") {
        Some(prefix) => match normalized.strip_prefix(prefix) {
            Some(rest) => {
                (prefix.ends_with('.') || prefix.ends_with(']'))
                    && (prefix.ends_with('.')
                        || rest.is_empty()
                        || rest.starts_with('.')
                        || rest.starts_with('['))
            }
            None => false,
        },
        None => normalized == pattern,
    }
}

/// 校验一条登记路径模式，防止写得过宽把真正的移植错误吞掉。
///
/// 规则：不能为空；`**` 只能出现在结尾一次，且紧跟在 `.` 或 `]` 之后；
/// `**` 之前的固定前缀至少 2 段（`snapshot.**` 太宽，须写成 `snapshot.players[*].**` 这类）。
///
/// # 错误
/// 返回违反的规则说明
pub fn validate_pattern(pattern: &str) -> Result<(), String> {
    if pattern.trim().is_empty() {
        return Err("模式为空".to_string());
    }
    let Some(idx) = pattern.find("**") else {
        return Ok(());
    };
    if idx + 2 != pattern.len() || pattern[..idx].contains("**") {
        return Err(format!("{pattern}: `**` 只能出现在模式结尾"));
    }
    let prefix = &pattern[..idx];
    if prefix.is_empty() {
        return Err(format!("{pattern}: `**` 前缀为空"));
    }
    if !(prefix.ends_with('.') || prefix.ends_with(']')) {
        return Err(format!("{pattern}: `**` 必须紧跟在 `.` 或 `]` 之后"));
    }
    let segments = prefix
        .trim_end_matches('.')
        .split('.')
        .filter(|s| !s.is_empty())
        .count();
    if segments < 2 {
        return Err(format!("{pattern}: `**` 前的固定前缀不足 2 段，范围过宽"));
    }
    Ok(())
}

/// 在给定登记表里找放行 `queue_id` 局 `path` 处取值为 `values` 的差异的条目（测试可传自建表）
pub fn find_expected_in(
    registry: &'static [ExpectedDiff],
    path: &str,
    queue_id: i64,
    values: &DiffValues<'_>,
) -> Option<&'static ExpectedDiff> {
    registry.iter().find(|d| d.covers(path, queue_id, values))
}

/// 记一处差异；是否命中登记表由 [`check_golden`] 按本局队列统一判定
fn push_diff(out: &mut Vec<Diff>, path: String, expected: Value, actual: Value) {
    out.push(Diff {
        path,
        expected,
        actual,
        registered: None,
    });
}

/// 递归比较两段 JSON，差异追加到 `out`（规则见模块文档；此处 `registered` 一律为 `None`）
pub fn diff_json(path: &str, expected: &Value, actual: &Value, out: &mut Vec<Diff>) {
    match (expected, actual) {
        (Value::Number(e), Value::Number(a)) => {
            let e = e.as_f64().unwrap_or(f64::NAN);
            let a = a.as_f64().unwrap_or(f64::NAN);
            let same = (e - a).abs() <= NUM_TOLERANCE;
            if !same {
                push_diff(out, path.to_string(), expected.clone(), actual.clone());
            }
        }
        (Value::Object(e), Value::Object(a)) => {
            let keys: BTreeSet<&String> = e.keys().chain(a.keys()).collect();
            for k in keys {
                diff_json(
                    &format!("{path}.{k}"),
                    e.get(k).unwrap_or(&Value::Null),
                    a.get(k).unwrap_or(&Value::Null),
                    out,
                );
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                push_diff(
                    out,
                    format!("{path}.length"),
                    Value::from(e.len()),
                    Value::from(a.len()),
                );
                return;
            }
            for (i, (ev, av)) in e.iter().zip(a).enumerate() {
                diff_json(&format!("{path}[{i}]"), ev, av, out);
            }
        }
        _ => {
            if expected != actual {
                push_diff(out, path.to_string(), expected.clone(), actual.clone());
            }
        }
    }
}

/// v2 `expected.cardSelection` 的 Rust 侧：整局选卡 id、每名玩家的单人选卡 id（键为 pid 字符串）
fn card_selection_value(cards: &[TimelineCard], pids: &[i64]) -> Value {
    let ids =
        |list: Vec<&TimelineCard>| -> Value { list.into_iter().map(|c| c.id.clone()).collect() };
    let mut players = serde_json::Map::new();
    for &pid in pids {
        players.insert(
            pid.to_string(),
            ids(select_cards(cards, ReviewMode::Player, Some(pid))),
        );
    }
    json!({
        "overview": ids(select_cards(cards, ReviewMode::Overview, None)),
        "players": players,
    })
}

/// `{ "<id>": "<名>" }` → id→名表（英雄名与技能名同形）
fn parse_name_map(label: &str, v: &Value) -> Result<HashMap<i64, String>, String> {
    let Some(map) = v.as_object() else {
        return Ok(HashMap::new());
    };
    map.iter()
        .map(|(k, name)| {
            let id = k
                .parse::<i64>()
                .map_err(|e| format!("{label} 键 {k} 不是数字: {e}"))?;
            Ok((id, name.as_str().unwrap_or_default().to_string()))
        })
        .collect()
}

/// 对一份黄金跑 Rust 并比对：`from_lcu` → `build_snapshot` 对 `expected.snapshot`，
/// `MatchInput.timeline`（Rust remap 结果）对 `expected.remappedTimeline`；
/// v2 起再用 `build_snapshot_timeline` 对 `expected.timelineCards` / `teamContext` / `cardSelection`
/// （Rust 返回 `None` 时三者都按 `null` 比）。
/// 名称表完全取自黄金（`championNames` / `spellNames` / `spellFallback`），不用 Rust 内置表；
/// `me_puuid` 取输入里的战绩查询对象（[`LcuGame::queried_puuid`]，即 app 调用方将传入的值），
/// 不看 TS 结果，所以 isMe 的任何分歧都会以登记表外差异暴露。
///
/// # 错误
/// 版本不在 [`MIN_GOLDEN_VERSION`]..=[`GOLDEN_VERSION`]、kind 不是 `lcu`、v2 缺 [`P2_KEYS`] 之一、输入解析失败
pub fn check_golden(golden: &Value) -> Result<GoldenReport, String> {
    let name = golden["name"].as_str().unwrap_or("?").to_string();
    let version = golden["version"].as_u64().unwrap_or(0);
    if !(MIN_GOLDEN_VERSION..=GOLDEN_VERSION).contains(&version) {
        return Err(format!(
            "{name}: 黄金版本 {version} 不在 {MIN_GOLDEN_VERSION}..={GOLDEN_VERSION} 内，请重新生成"
        ));
    }
    if golden["kind"] != "lcu" {
        return Err(format!("{name}: 不支持的 kind {}", golden["kind"]));
    }
    let expected = &golden["expected"];
    if version >= 2 {
        if let Some(key) = P2_KEYS.iter().find(|k| expected.get(**k).is_none()) {
            return Err(format!("{name}: v{version} 黄金缺 expected.{key}"));
        }
    }
    let input = &golden["input"];
    let game: LcuGame = serde_json::from_value(input["game"].clone())
        .map_err(|e| format!("{name}: input.game 解析失败: {e}"))?;
    let slim: Option<SlimTimeline> = serde_json::from_value(input["slim"].clone())
        .map_err(|e| format!("{name}: input.slim 解析失败: {e}"))?;
    let fallback = input["spellFallback"]
        .as_str()
        .ok_or_else(|| format!("{name}: input.spellFallback 缺失"))?
        .to_string();
    let names = NameTable::with_spells(
        parse_name_map("championNames", &input["championNames"])?,
        parse_name_map("spellNames", &input["spellNames"])?,
        fallback,
    );

    let match_input = from_lcu(&game, slim.as_ref(), &names, game.queried_puuid());
    let snap = build_snapshot(&match_input);
    let snapshot =
        serde_json::to_value(&snap).map_err(|e| format!("{name}: 快照序列化失败: {e}"))?;
    let remapped = serde_json::to_value(&match_input.timeline)
        .map_err(|e| format!("{name}: 时间线序列化失败: {e}"))?;

    let mut diffs = Vec::new();
    diff_json("snapshot", &expected["snapshot"], &snapshot, &mut diffs);
    diff_json(
        "remappedTimeline",
        &expected["remappedTimeline"],
        &remapped,
        &mut diffs,
    );

    // P2（v2 起）：卡片、队伍上下文、选卡；Rust 无卡片时三者都是 null，对应 TS 的 null
    let (mut cards, mut team_context, mut selection) = (Value::Null, Value::Null, Value::Null);
    // TS 卡片（经 P2-F1 预处理后）：谓词按下标对照同一张卡
    let mut expected_cards = Value::Null;
    let mut timeline_cards = None;
    if version >= 2 {
        if let Some(t) = build_snapshot_timeline(&match_input, &snap) {
            let pids: Vec<i64> = snap.players.iter().map(|p| p.participant_id).collect();
            cards = serde_json::to_value(&t.cards)
                .map_err(|e| format!("{name}: 卡片序列化失败: {e}"))?;
            team_context = serde_json::to_value(&t.team_context)
                .map_err(|e| format!("{name}: 队伍上下文序列化失败: {e}"))?;
            selection = card_selection_value(&t.cards, &pids);
        }
        timeline_cards = expected["timelineCards"].as_array().map(Vec::len);
        // P2-F1：先摘掉 TS 给 remap 失配玩家出的全 0 视野卡（每张记一处差异），再逐张比对
        expected_cards = expected["timelineCards"].clone();
        let mut expected_selection = expected["cardSelection"].clone();
        let p1_roots = [("snapshot", &snapshot), ("remappedTimeline", &remapped)];
        diffs.extend(strip_p2_f1_cards(
            &mut expected_cards,
            &mut expected_selection,
            &p1_roots,
        ));
        diff_json("timelineCards", &expected_cards, &cards, &mut diffs);
        diff_json(
            "teamContext",
            &expected["teamContext"],
            &team_context,
            &mut diffs,
        );
        diff_json("cardSelection", &expected_selection, &selection, &mut diffs);
    }

    let roots = [
        ("snapshot", &snapshot),
        ("remappedTimeline", &remapped),
        ("timelineCards", &cards),
        ("teamContext", &team_context),
        ("cardSelection", &selection),
    ];
    for d in &mut diffs {
        let values = DiffValues {
            expected: &d.expected,
            actual: &d.actual,
            actual_parent: parent_of(&roots, &d.path),
            cards: card_pair(&expected_cards, &cards, &d.path),
            actual_roots: &roots,
        };
        d.registered =
            find_expected_in(EXPECTED_DIFFS, &d.path, game.queue_id, &values).map(|e| e.id);
    }
    Ok(GoldenReport {
        name,
        diffs,
        timeline_cards,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GOLDEN_A: &str = include_str!("../../tests/fixtures/parity/regression-a.golden.json");
    const GOLDEN_B: &str = include_str!("../../tests/fixtures/parity/regression-b.golden.json");
    /// 回归局 A 的变体（`game.queueId` 420 → 400），TS 实生成
    const GOLDEN_A_Q400: &str =
        include_str!("../../tests/fixtures/parity/regression-a-q400.golden.json");
    /// 回归局 A 的变体（gameDetail 身份：pid 3 删 tagLine；pid 7 删 gameName/tagLine、
    /// 加 summonerName；pid 8 名字全删），TS 实生成
    const GOLDEN_A_NAMES: &str =
        include_str!("../../tests/fixtures/parity/regression-a-missing-names.golden.json");
    /// 回归局 A 的 app 形状变体：经 app `Game` serde 往返（与本人语料同形，名字字段是 String），
    /// 再把 gameDetail 身份 pid 3 的 tagLine、pid 7 的 gameName/tagLine（另设 summonerName）、
    /// pid 8 的 gameName/summonerName 置为空串，TS 实生成
    const GOLDEN_A_APP_NAMES: &str =
        include_str!("../../tests/fixtures/parity/regression-a-app-blank-names.golden.json");
    /// 回归局 A 的 remap 失配变体：DETAILS 侧（`input.slim.participants`）LCU pid 7 那人的 puuid
    /// 改成名册里没有的值，其帧被丢、事件记成 0，TS 实生成（P2-F1）
    const GOLDEN_A_REMAP_MISS: &str =
        include_str!("../../tests/fixtures/parity/regression-a-remap-miss.golden.json");

    fn diffs(expected: Value, actual: Value) -> Vec<Diff> {
        let mut out = Vec::new();
        diff_json("root", &expected, &actual, &mut out);
        out
    }

    #[test]
    fn should_redact_name_and_puuid_paths_only() {
        for p in [
            "snapshot.players[3].name",
            "snapshot.teams[0].players[1].vsLaneOpponent.opponentName",
            "snapshot.players[0].summonerName",
            "snapshot.players[0].puuid",
            "snapshot.me.PUUID",
            "snapshot.currentPlayerKey.gameName",
        ] {
            assert!(is_sensitive_path(p), "{p} 应脱敏");
        }
        for p in [
            "snapshot.players[3].teamPosition",
            "snapshot.players[0].kills",
            "snapshot.players[0].controlWardsPlaced",
        ] {
            assert!(!is_sensitive_path(p), "{p} 不应脱敏");
        }
    }

    #[test]
    fn should_treat_missing_key_as_null() {
        assert!(diffs(json!({ "a": 1, "b": null }), json!({ "a": 1 })).is_empty());
        assert!(diffs(json!({ "a": 1 }), json!({ "a": 1, "c": null })).is_empty());
        let d = diffs(json!({ "a": 1 }), json!({ "a": 1, "c": 2 }));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].path, "root.c");
    }

    #[test]
    fn should_tolerate_tiny_float_noise_only() {
        assert!(diffs(json!({ "x": 1.0 }), json!({ "x": 1.0 + 1e-10 })).is_empty());
        assert!(diffs(json!({ "x": 6 }), json!({ "x": 6.0 })).is_empty());
        assert_eq!(
            diffs(json!({ "x": 1.0 }), json!({ "x": 1.000001 })).len(),
            1
        );
    }

    #[test]
    fn should_flag_string_bool_and_order_differences() {
        assert_eq!(diffs(json!("胜方"), json!("败方")).len(), 1);
        assert_eq!(diffs(json!(true), json!(false)).len(), 1);
        let d = diffs(json!([1, 2]), json!([2, 1]));
        let paths: Vec<&str> = d.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(paths, vec!["root[0]", "root[1]"]);
        assert_eq!(diffs(json!(1), json!("1")).len(), 1);
    }

    #[test]
    fn should_flag_array_length_mismatch_once() {
        let d = diffs(json!({ "xs": [1, 2, 3] }), json!({ "xs": [1, 2] }));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].path, "root.xs.length");
        assert_eq!(d[0].expected, json!(3));
        assert_eq!(d[0].actual, json!(2));
    }

    #[test]
    fn should_normalize_indices_and_match_patterns() {
        assert_eq!(
            normalize_path("snapshot.players[3].kda"),
            "snapshot.players[*].kda"
        );
        assert_eq!(
            normalize_path("snapshot.teams[1].players[12].perks.primary"),
            "snapshot.teams[*].players[*].perks.primary"
        );
        assert!(path_matches(
            "snapshot.players[*].kda",
            "snapshot.players[0].kda"
        ));
        assert!(!path_matches(
            "snapshot.players[*].kda",
            "snapshot.players[0].kdaDiff"
        ));
        assert!(path_matches(
            "snapshot.players[*].**",
            "snapshot.players[4].multiKills.double"
        ));
        assert!(!path_matches(
            "snapshot.players[*].**",
            "snapshot.teams[0].result"
        ));
    }

    /// 无父对象的取值（自建表测试用）
    fn vals<'a>(expected: &'a Value, actual: &'a Value) -> DiffValues<'a> {
        DiffValues {
            expected,
            actual,
            actual_parent: None,
            cards: None,
            actual_roots: &[],
        }
    }

    #[test]
    fn should_find_registered_diff_in_custom_registry() {
        const REGISTRY: &[ExpectedDiff] = &[ExpectedDiff {
            id: "T-1",
            paths: &[
                "snapshot.players[*].kda",
                "snapshot.teams[*].players[*].kda",
            ],
            queues: &[],
            when: None,
            ts: "ts",
            rust: "rust",
            reason: "测试",
            test: "should_find_registered_diff_in_custom_registry",
            affects_score: false,
        }];
        let (e, a) = (json!(1), json!(2));
        let find =
            |path: &str, q: i64| find_expected_in(REGISTRY, path, q, &vals(&e, &a)).map(|d| d.id);
        assert_eq!(find("snapshot.players[7].kda", 420), Some("T-1"));
        assert_eq!(find("snapshot.teams[1].players[2].kda", 450), Some("T-1"));
        assert!(find("snapshot.players[7].gold", 420).is_none());
    }

    #[test]
    fn should_only_cover_listed_queues() {
        const REGISTRY: &[ExpectedDiff] = &[ExpectedDiff {
            id: "T-2",
            paths: &["snapshot.modeContext.hasLanes"],
            queues: &[400],
            when: None,
            ts: "ts",
            rust: "rust",
            reason: "测试",
            test: "should_only_cover_listed_queues",
            affects_score: false,
        }];
        let (f, t) = (json!(false), json!(true));
        let path = "snapshot.modeContext.hasLanes";
        assert!(find_expected_in(REGISTRY, path, 400, &vals(&f, &t)).is_some());
        assert!(find_expected_in(REGISTRY, path, 420, &vals(&f, &t)).is_none());
    }

    #[test]
    fn should_not_register_when_value_predicate_fails() {
        fn ts_is_zero(v: &DiffValues<'_>) -> bool {
            v.expected.as_f64() == Some(0.0)
        }
        const REGISTRY: &[ExpectedDiff] = &[ExpectedDiff {
            id: "T-3",
            paths: &["snapshot.players[*].kda"],
            queues: &[],
            when: Some(ts_is_zero),
            ts: "ts",
            rust: "rust",
            reason: "测试",
            test: "should_not_register_when_value_predicate_fails",
            affects_score: false,
        }];
        let path = "snapshot.players[0].kda";
        let (zero, two, three) = (json!(0), json!(2), json!(3));
        assert!(find_expected_in(REGISTRY, path, 420, &vals(&zero, &three)).is_some());
        assert!(find_expected_in(REGISTRY, path, 420, &vals(&two, &three)).is_none());
    }

    /// 用真实登记表判一处差异；`parent` 为 Rust 输出里该字段所在对象
    fn registered_as(
        path: &str,
        e: Value,
        a: Value,
        parent: Option<Value>,
    ) -> Option<&'static str> {
        let values = DiffValues {
            expected: &e,
            actual: &a,
            actual_parent: parent.as_ref(),
            cards: None,
            actual_roots: &[],
        };
        find_expected_in(EXPECTED_DIFFS, path, 420, &values).map(|d| d.id)
    }

    #[test]
    fn should_require_control_wards_to_match_rust_vision_wards_bought() {
        let cw = "snapshot.players[1].controlWardsPlaced";
        let player =
            |vwb: Value| Some(json!({ "controlWardsPlaced": 3, "visionWardsBought": vwb }));
        assert_eq!(
            registered_as(cw, json!(0), json!(3), player(json!(3))),
            Some("P1-F3")
        );
        assert_eq!(
            registered_as(cw, Value::Null, json!(3), player(json!(3))),
            Some("P1-F3")
        );
        // Rust 值与同一玩家的 visionWardsBought 不等 → 登记表外
        assert_eq!(
            registered_as(cw, json!(0), json!(3), player(json!(4))),
            None
        );
        assert_eq!(
            registered_as(cw, json!(0), json!(3), player(Value::Null)),
            None
        );
        assert_eq!(registered_as(cw, json!(0), json!(3), None), None);
        // TS 不是 0 / null，或 Rust 不是数字 → 登记表外
        assert_eq!(
            registered_as(cw, json!(2), json!(3), player(json!(3))),
            None
        );
        assert_eq!(
            registered_as(cw, json!(0), Value::Null, player(Value::Null)),
            None
        );
    }

    #[test]
    fn should_accept_only_rule_shaped_display_name_fallbacks() {
        for path in [
            "snapshot.teams[0].players[1].name",
            "snapshot.players[2].vsLaneOpponent.opponentName",
        ] {
            let f4 = |e: &str, a: &str| registered_as(path, json!(e), json!(a), None);
            // g# / g#undefined → Rust 恰为 g
            assert_eq!(f4("丙#", "丙"), Some("P1-F4"));
            assert_eq!(f4("甲#undefined", "甲"), Some("P1-F4"));
            // #… / undefined#… → summonerName / 未知玩家（无 # 无 undefined）
            assert_eq!(f4("#", "未知玩家"), Some("P1-F4"));
            assert_eq!(f4("#9", "旧召唤师名"), Some("P1-F4"));
            assert_eq!(f4("undefined#undefined", "未知玩家"), Some("P1-F4"));
            assert_eq!(f4("undefined#9", "旧名"), Some("P1-F4"));
            // Rust 值不对
            assert_eq!(f4("丙#", "丁"), None);
            assert_eq!(f4("甲#undefined", "甲#undefined"), None);
            // Rust 值带 # / undefined
            assert_eq!(f4("#9", "某#9"), None);
            assert_eq!(f4("undefined#undefined", "undefined"), None);
            // 真实名字里含 undefined，不是缺字段
            assert_eq!(f4("myundefined#1", "myundefined"), None);
            assert_eq!(f4("甲#undefinedX", "甲"), None);
            // 两段都齐全的普通改名
            assert_eq!(f4("甲#1", "乙#1"), None);
            assert_eq!(f4("甲#1", "甲"), None);
        }
    }

    #[test]
    fn should_resolve_parent_of_diff_path() {
        let snap = json!({ "players": [{ "a": 1 }, { "a": 2, "o": { "b": 3 } }] });
        let tl = json!({ "frames": [] });
        let roots = [("snapshot", &snap), ("remappedTimeline", &tl)];
        assert_eq!(
            parent_of(&roots, "snapshot.players[1].a"),
            Some(&snap["players"][1])
        );
        assert_eq!(
            parent_of(&roots, "snapshot.players[1].o.b"),
            Some(&snap["players"][1]["o"])
        );
        assert_eq!(
            parent_of(&roots, "remappedTimeline.frames.length"),
            Some(&tl["frames"])
        );
        assert_eq!(parent_of(&roots, "snapshot.players[9].a"), None);
        assert_eq!(parent_of(&roots, "other.x"), None);
    }

    #[test]
    fn should_flag_control_ward_mutation_outside_predicate() {
        let paths = mutated_paths(|e| {
            e["snapshot"]["players"][1]["controlWardsPlaced"] = Value::from(7);
        });
        assert_eq!(paths, vec!["snapshot.players[1].controlWardsPlaced"]);
    }

    #[test]
    fn should_keep_registry_entries_complete_and_unique() {
        let mut ids = std::collections::HashSet::new();
        for d in EXPECTED_DIFFS {
            assert!(ids.insert(d.id), "登记编号重复: {}", d.id);
            assert!(!d.paths.is_empty(), "{} 没有登记路径", d.id);
            for (field, v) in [
                ("ts", d.ts),
                ("rust", d.rust),
                ("reason", d.reason),
                ("test", d.test),
            ] {
                assert!(!v.trim().is_empty(), "{} 的 {field} 为空", d.id);
            }
        }
    }

    #[test]
    fn should_validate_registry_patterns() {
        for d in EXPECTED_DIFFS {
            for p in d.paths {
                validate_pattern(p).unwrap_or_else(|e| panic!("{} 的路径 {p} 非法: {e}", d.id));
            }
        }
    }

    #[test]
    fn should_accept_good_and_reject_bad_patterns() {
        for good in [
            "snapshot.players[*].kda",
            "snapshot.players[*].**",
            "snapshot.modeContext.**",
            "remappedTimeline.frames[*].**",
        ] {
            assert!(validate_pattern(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "**",
            ".**",
            "snapshot.**",
            "snapshot**",
            "snapshot.players**",
            "snapshot.players[*]**x",
            "snapshot.**.kda",
            "a.b.****",
        ] {
            assert!(validate_pattern(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn should_not_match_across_segment_boundary() {
        assert!(!path_matches("snapshot.players**", "snapshot.playersX"));
        assert!(!path_matches(
            "snapshot.players[*]**",
            "snapshot.players[0]X"
        ));
        assert!(path_matches(
            "snapshot.players[*]**",
            "snapshot.players[0].kda"
        ));
    }

    fn mutated_paths(mutate: impl FnOnce(&mut Value)) -> Vec<String> {
        let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        mutate(&mut golden["expected"]);
        let report = check_golden(&golden).unwrap();
        report.unregistered().map(|d| d.path.clone()).collect()
    }

    #[test]
    fn should_detect_remapped_timeline_mutations() {
        let paths = mutated_paths(|e| {
            let g = &mut e["remappedTimeline"]["frames"][1]["players"][0]["totalGold"];
            *g = Value::from(g.as_f64().unwrap() + 1.0);
        });
        assert_eq!(
            paths,
            vec!["remappedTimeline.frames[1].players[0].totalGold"]
        );

        let paths = mutated_paths(|e| {
            e["remappedTimeline"]["events"]
                .as_array_mut()
                .unwrap()
                .pop();
        });
        assert_eq!(paths, vec!["remappedTimeline.events.length"]);
    }

    #[test]
    fn should_flag_flipped_is_me_as_unregistered() {
        for idx in [0usize, 3] {
            let paths = mutated_paths(|e| {
                let v = &mut e["snapshot"]["players"][idx]["isMe"];
                *v = Value::Bool(!v.as_bool().unwrap());
            });
            assert_eq!(paths, vec![format!("snapshot.players[{idx}].isMe")]);
        }
    }

    #[test]
    fn should_derive_me_puuid_from_queried_player_not_ts_output() {
        let golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let game: LcuGame = serde_json::from_value(golden["input"]["game"].clone()).unwrap();
        let me = game.queried_puuid().expect("回归局 A 顶层身份有 puuid");
        let input = from_lcu(&game, None, &NameTable::default(), Some(me));
        let me_pids: Vec<i64> = input
            .players
            .iter()
            .filter(|p| p.is_me)
            .map(|p| p.participant_id)
            .collect();
        assert_eq!(me_pids, vec![4]);
    }

    #[test]
    fn should_detect_removed_snapshot_player_key() {
        let paths = mutated_paths(|e| {
            e["snapshot"]["players"][0]
                .as_object_mut()
                .unwrap()
                .remove("kda");
        });
        assert_eq!(paths, vec!["snapshot.players[0].kda"]);
    }

    #[test]
    fn should_detect_swapped_snapshot_players() {
        let paths = mutated_paths(|e| e["snapshot"]["players"].as_array_mut().unwrap().swap(0, 1));
        assert!(
            paths.iter().any(|p| p.starts_with("snapshot.players[0].")),
            "{paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.starts_with("snapshot.players[1].")),
            "{paths:?}"
        );
        assert!(
            paths.iter().all(|p| p.starts_with("snapshot.players[")),
            "{paths:?}"
        );
    }

    #[test]
    fn should_detect_extra_array_elements() {
        for key in ["players", "teams"] {
            let paths = mutated_paths(|e| {
                let arr = e["snapshot"][key].as_array_mut().unwrap();
                let first = arr[0].clone();
                arr.push(first);
            });
            assert_eq!(paths, vec![format!("snapshot.{key}.length")]);
        }
    }

    /// v2 黄金 A 的 TS 卡片
    fn golden_a_cards() -> Vec<Value> {
        let g: Value = serde_json::from_str(GOLDEN_A).unwrap();
        g["expected"]["timelineCards"].as_array().unwrap().clone()
    }

    #[test]
    fn should_redact_card_text_paths() {
        for p in [
            "timelineCards[3].text",
            "timelineCards[3]",
            "timelineCards",
            "timelineCards[0].numbers[2]",
        ] {
            assert!(is_sensitive_path(p), "{p} 应脱敏");
        }
        for p in [
            "timelineCards.length",
            "timelineCards[3].minute",
            "timelineCards[3].id",
            "teamContext.4.deaths",
            "cardSelection.players.4[0]",
        ] {
            assert!(!is_sensitive_path(p), "{p} 不应脱敏");
        }
    }

    #[test]
    fn should_detect_card_text_mutation() {
        let paths = mutated_paths(|e| {
            e["timelineCards"][0]["text"] = Value::from("篡改后的卡片");
        });
        assert_eq!(paths, vec!["timelineCards[0].text"]);
    }

    /// 一张卡：`numbers` 由文本派生
    fn card_with_text(kind: &str, text: &str) -> Value {
        json!({ "id": "D1", "kind": kind, "text": text, "numbers": extract_numbers(text) })
    }

    /// 用真实登记表判一处卡片差异；`cards` 为 (TS 卡, Rust 卡)
    fn card_registered_as(path: &str, ts: &Value, rust: &Value) -> Option<&'static str> {
        let (e, a) = (&ts["text"], &rust["text"]);
        let values = DiffValues {
            expected: e,
            actual: a,
            actual_parent: Some(rust),
            cards: Some((ts, rust)),
            actual_roots: &[],
        };
        find_expected_in(EXPECTED_DIFFS, path, 420, &values).map(|d| d.id)
    }

    /// P2-F2 只放行「文本只在最近队友片段不同、Rust 更远或变成位置未知」的死亡卡
    #[test]
    fn should_accept_only_farther_nearest_ally_segment() {
        let death = |ally: &str, killer: &str| {
            card_with_text(
                "death",
                &format!(
                    "12:34 卡莎(某人) 死于下路｜击杀：{killer}｜伤害来源：皇子60%（R为主）｜{ally}｜之后 60 秒内己方丢失：无"
                ),
            )
        };
        let ts = death("最近队友约 700 码", "皇子");
        for path in [
            "timelineCards[3].text",
            "timelineCards[3].numbers[4]",
            "timelineCards[3].numbers.length",
        ] {
            let f2 = |rust: &Value| card_registered_as(path, &ts, rust);
            assert_eq!(f2(&death("最近队友约 6500 码", "皇子")), Some("P2-F2"));
            assert_eq!(f2(&death("队友位置未知", "皇子")), Some("P2-F2"));
            // 更近 / 相等不是跳过阵亡队友能产生的
            assert_eq!(f2(&death("最近队友约 600 码", "皇子")), None);
            // 别的片段也变了
            assert_eq!(f2(&death("最近队友约 6500 码", "妖姬")), None);
            // 码数不是 100 的整数倍、或不是该片段的格式
            assert_eq!(f2(&death("最近队友约 6550 码", "皇子")), None);
            assert_eq!(f2(&death("最近队友 6500 码", "皇子")), None);
            // 卡种不对
            let mut not_death = death("最近队友约 6500 码", "皇子");
            not_death["kind"] = Value::from("fight");
            assert_eq!(f2(&not_death), None);
            // numbers 与文本对不上
            let mut bad_numbers = death("最近队友约 6500 码", "皇子");
            bad_numbers["numbers"] = json!([1, 2, 3]);
            assert_eq!(f2(&bad_numbers), None);
        }
        // TS 位置未知 → Rust 有距离：不可能由跳过队友产生
        let ts_unknown = death("队友位置未知", "皇子");
        assert_eq!(
            card_registered_as(
                "timelineCards[3].text",
                &ts_unknown,
                &death("最近队友约 900 码", "皇子")
            ),
            None
        );
        // 没有卡片上下文时不放行
        assert_eq!(
            registered_as(
                "timelineCards[3].text",
                ts["text"].clone(),
                Value::from("x"),
                None
            ),
            None
        );
    }

    /// 死亡卡最近队友以外的片段被改，即使该卡也有 P2-F2 变化，仍是登记表外差异
    #[test]
    fn should_flag_death_text_mutation_outside_nearest_ally() {
        let k = golden_a_cards()
            .iter()
            .position(|c| c["kind"] == "death")
            .expect("A 有死亡卡");
        let paths = mutated_paths(|e| {
            let t = &mut e["timelineCards"][k]["text"];
            *t = Value::from(t.as_str().unwrap().replacen("｜击杀：", "｜击杀：某", 1));
        });
        assert_eq!(paths, vec![format!("timelineCards[{k}].text")]);
    }

    #[test]
    fn should_parse_turn_card_text() {
        let t = "2:00-4:00 经济转折：蓝方领先 200 → 红方领先 2500（红方 +2700）｜期间：击杀 蓝方1:0红方；蓝方推掉红方上路一塔";
        assert_eq!(
            parse_turn_text(t),
            Some(TurnText {
                from: "2:00",
                to: "4:00",
                start: 200,
                end: -2500,
                delta: -2700,
                during: "击杀 蓝方1:0红方；蓝方推掉红方上路一塔",
            })
        );
        assert_eq!(
            parse_turn_text("0:00-2:00 经济转折：持平 → 持平（红方 +0）｜期间：击杀 蓝方0:0红方")
                .map(|x| (x.start, x.end, x.delta)),
            Some((0, 0, 0))
        );
        for bad in [
            "0:00-2:00 经济转折：持平 → 持平（蓝方 +0）｜期间：x",
            "0:00-2:00 经济转折：蓝方领先 0 → 持平（红方 +0）｜期间：x",
            "0:00-2:00 经济转折：持平 → 蓝方领先 2000（蓝方 2000）｜期间：x",
            "0:00-2:00 持平 → 蓝方领先 2000（蓝方 +2000）｜期间：x",
            "0:30 卡莎(某人) 死于下路｜击杀：皇子",
        ] {
            assert_eq!(parse_turn_text(bad), None, "{bad}");
        }
    }

    /// P2-F3 只放行「同一窗口、两侧经济差恰为各自口径在首尾帧上的取值」的转折卡；
    /// Rust 文本由 `build_turn_cards` 实算，TS 文本按 TS 口径（名册外 pid 记红方）手写
    #[test]
    fn should_accept_only_unrostered_gold_shift_in_turn_card() {
        use crate::lcu::api::timeline::{SlimFrame, SlimPlayerFrame};
        use crate::match_analysis::timeline::test_helpers::{input, pf, roster, timeline};
        use crate::match_analysis::timeline::turn::build_turn_cards;

        // 名册 1-10；名册外 pid 11 第 1 分钟起有 500 经济，pid 1 第 2 分钟 2000
        let gold = |g1: i64, g11: i64| {
            let mut players: Vec<SlimPlayerFrame> = (1..=10).map(pf).collect();
            players[0].total_gold = g1;
            players.push(SlimPlayerFrame {
                total_gold: g11,
                ..pf(11)
            });
            players
        };
        let frames: Vec<SlimFrame> = [(0, 0, 0), (60000, 0, 500), (120000, 2000, 500)]
            .into_iter()
            .map(|(timestamp, g1, g11)| SlimFrame {
                timestamp,
                players: gold(g1, g11),
            })
            .collect();
        let tl = timeline(frames, vec![]);
        let rust_cards = build_turn_cards(&input(tl.clone()));
        assert_eq!(rust_cards.len(), 1);
        let rust_text = rust_cards[0].text.clone();
        assert_eq!(
            rust_text,
            "0:00-2:00 经济转折：持平 → 蓝方领先 2000（蓝方 +2000）｜期间：击杀 蓝方0:0红方"
        );
        let snapshot = json!({ "players": roster() });
        let remapped = serde_json::to_value(&tl).unwrap();
        let roots = [("snapshot", &snapshot), ("remappedTimeline", &remapped)];
        let turn = |text: &str| json!({ "id": "T1", "kind": "turn", "minute": 0, "text": text, "numbers": extract_numbers(text) });
        let rust = turn(&rust_text);
        let f3 = |ts: &Value, rust: &Value, roots: &[(&str, &Value)], path: &str| {
            let values = DiffValues {
                expected: &ts["text"],
                actual: &rust["text"],
                actual_parent: Some(rust),
                cards: Some((ts, rust)),
                actual_roots: roots,
            };
            find_expected_in(EXPECTED_DIFFS, path, 420, &values).map(|d| d.id)
        };
        let ts_text =
            "0:00-2:00 经济转折：持平 → 蓝方领先 1500（蓝方 +1500）｜期间：击杀 蓝方0:0红方";
        for path in [
            "timelineCards[0].text",
            "timelineCards[0].numbers[2]",
            "timelineCards[0].numbers.length",
        ] {
            assert_eq!(f3(&turn(ts_text), &rust, &roots, path), Some("P2-F3"));
            // TS 数值与 TS 口径对不上
            let off =
                "0:00-2:00 经济转折：持平 → 蓝方领先 1400（蓝方 +1400）｜期间：击杀 蓝方0:0红方";
            assert_eq!(f3(&turn(off), &rust, &roots, path), None);
            // 「期间」不同
            let during =
                "0:00-2:00 经济转折：持平 → 蓝方领先 1500（蓝方 +1500）｜期间：击杀 蓝方1:0红方";
            assert_eq!(f3(&turn(during), &rust, &roots, path), None);
            // 时间窗不同（名册外玩家改变了窗口选择）
            let window =
                "1:00-3:00 经济转折：持平 → 蓝方领先 1500（蓝方 +1500）｜期间：击杀 蓝方0:0红方";
            assert_eq!(f3(&turn(window), &rust, &roots, path), None);
            // 卡种不对
            let mut not_turn = turn(ts_text);
            not_turn["kind"] = Value::from("fight");
            assert_eq!(f3(&not_turn, &rust, &roots, path), None);
            // 缺上下文
            assert_eq!(f3(&turn(ts_text), &rust, &[], path), None);
        }
        // 帧里没有名册外玩家：两口径相同，TS 文本的偏移解释不了
        let mut plain = tl.clone();
        for f in &mut plain.frames {
            f.players.retain(|p| p.participant_id != 11);
        }
        let plain = serde_json::to_value(&plain).unwrap();
        let roots = [("snapshot", &snapshot), ("remappedTimeline", &plain)];
        assert_eq!(
            f3(&turn(ts_text), &rust, &roots, "timelineCards[0].text"),
            None
        );
    }

    #[test]
    fn should_detect_dropped_card() {
        let paths = mutated_paths(|e| {
            e["timelineCards"].as_array_mut().unwrap().pop();
        });
        assert_eq!(paths, vec!["timelineCards.length"]);
    }

    #[test]
    fn should_detect_reordered_cards() {
        let paths = mutated_paths(|e| {
            e["timelineCards"].as_array_mut().unwrap().swap(0, 1);
        });
        assert!(
            paths.contains(&"timelineCards[0].id".to_string()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"timelineCards[1].id".to_string()),
            "{paths:?}"
        );
        assert!(
            paths
                .iter()
                .all(|p| p.starts_with("timelineCards[0].") || p.starts_with("timelineCards[1].")),
            "{paths:?}"
        );
    }

    #[test]
    fn should_detect_card_number_and_minute_mutations() {
        let k = golden_a_cards()
            .iter()
            .position(|c| !c["numbers"].as_array().unwrap().is_empty())
            .expect("A 至少一张卡片带数字");
        let paths = mutated_paths(|e| {
            let n = &mut e["timelineCards"][k]["numbers"][0];
            *n = Value::from(n.as_f64().unwrap() + 1.0);
        });
        assert_eq!(paths, vec![format!("timelineCards[{k}].numbers[0]")]);
        let paths = mutated_paths(|e| {
            let m = &mut e["timelineCards"][0]["minute"];
            *m = Value::from(m.as_f64().unwrap() + 1e-6);
        });
        assert_eq!(paths, vec!["timelineCards[0].minute"]);
        // 容差内的浮点噪声不报
        let paths = mutated_paths(|e| {
            let m = &mut e["timelineCards"][0]["minute"];
            *m = Value::from(m.as_f64().unwrap() + 1e-12);
        });
        assert!(paths.is_empty(), "{paths:?}");
    }

    #[test]
    fn should_detect_team_context_mutations() {
        let paths = mutated_paths(|e| {
            let d = &mut e["teamContext"]["4"]["deathsAfterTeammatesDown"];
            *d = Value::from(d.as_i64().unwrap() + 1);
        });
        assert_eq!(paths, vec!["teamContext.4.deathsAfterTeammatesDown"]);
        let paths = mutated_paths(|e| {
            e["teamContext"]["4"]["laneGoldDiff14"] = Value::Null;
        });
        assert_eq!(paths, vec!["teamContext.4.laneGoldDiff14"]);
    }

    #[test]
    fn should_detect_card_selection_mutations() {
        let paths = mutated_paths(|e| {
            e["cardSelection"]["overview"].as_array_mut().unwrap().pop();
        });
        assert_eq!(paths, vec!["cardSelection.overview.length"]);
        let paths = mutated_paths(|e| {
            e["cardSelection"]["players"]["4"][0] = Value::from("X99");
        });
        assert_eq!(paths, vec!["cardSelection.players.4[0]"]);
    }

    #[test]
    fn should_detect_nulled_timeline_cards() {
        let paths = mutated_paths(|e| {
            e["timelineCards"] = Value::Null;
        });
        assert_eq!(paths, vec!["timelineCards"]);
    }

    /// v1 黄金（无 P2 段）只比 P1 两个根，结果与 P1 期间一致
    #[test]
    fn should_check_only_p1_sections_of_v1_golden() {
        let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        golden["version"] = Value::from(1);
        let expected = golden["expected"].as_object_mut().unwrap();
        for key in P2_KEYS {
            expected.remove(key);
        }
        let report = check_golden(&golden).unwrap();
        assert_eq!(report.timeline_cards, None);
        assert_eq!(report.unregistered().count(), 0);
        assert_eq!(report.diffs.len(), 16, "回归局 A 只有 P1-F3×16");
    }

    #[test]
    fn should_reject_v2_golden_missing_p2_section() {
        for key in P2_KEYS {
            let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
            golden["expected"].as_object_mut().unwrap().remove(key);
            let err = check_golden(&golden).unwrap_err();
            assert!(err.contains(key), "{err}");
        }
        let err = check_golden(&json!({ "version": 0, "kind": "lcu", "name": "x" })).unwrap_err();
        assert!(err.contains("版本"), "{err}");
    }

    #[test]
    fn should_compare_timeline_cards_in_every_committed_golden() {
        for text in [
            GOLDEN_A,
            GOLDEN_B,
            GOLDEN_A_Q400,
            GOLDEN_A_NAMES,
            GOLDEN_A_APP_NAMES,
            GOLDEN_A_REMAP_MISS,
        ] {
            let golden: Value = serde_json::from_str(text).unwrap();
            assert_eq!(golden["version"], Value::from(GOLDEN_VERSION));
            let report = check_golden(&golden).unwrap();
            let n = golden["expected"]["timelineCards"].as_array().map(Vec::len);
            assert!(n.unwrap_or(0) > 0, "{} 没有时间线卡片", report.name);
            assert_eq!(report.timeline_cards, n, "{}", report.name);
            // P1 差异只在 snapshot 段；卡片段只允许 P2 登记项（P2-Fn）放行的差异，队伍上下文与选卡一处都不许有
            let p2_registered = |d: &Diff| {
                d.path.starts_with("timelineCards")
                    && d.registered.is_some_and(|id| id.starts_with("P2-"))
            };
            let stray: Vec<&Diff> = report
                .diffs
                .iter()
                .filter(|d| !d.path.starts_with("snapshot.") && !p2_registered(d))
                .collect();
            assert!(
                stray.is_empty(),
                "{} 的 P2 段有差异：{stray:?}",
                report.name
            );
        }
    }

    /// v2 黄金 A 的 remap 失配变体里，TS 给失配玩家（pid 7）的全 0 视野卡
    fn remap_miss_vision_card() -> (Value, Value, Value) {
        let g: Value = serde_json::from_str(GOLDEN_A_REMAP_MISS).unwrap();
        let card = g["expected"]["timelineCards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["kind"] == "vision" && c["subjects"][0] == 7)
            .unwrap()
            .clone();
        (
            card,
            g["expected"]["snapshot"].clone(),
            g["expected"]["remappedTimeline"].clone(),
        )
    }

    /// P2-F1 谓词只认「名册内、帧里没出现的玩家的全 0 视野卡，且 Rust 侧无此卡」
    #[test]
    fn should_strip_only_all_zero_vision_card_of_unmapped_player() {
        let (card, snapshot, tl) = remap_miss_vision_card();
        let roots = [("snapshot", &snapshot), ("remappedTimeline", &tl)];
        let f1 = |card: &Value, actual: &Value| {
            p2_f1_vision_card_of_unmapped_player(&DiffValues {
                expected: card,
                actual,
                actual_parent: None,
                cards: None,
                actual_roots: &roots,
            })
        };
        assert!(f1(&card, &Value::Null));
        // Rust 侧不是缺卡
        assert!(!f1(&card, &card));
        // 文本里有一个非 0 计数（不是失配玩家的卡）
        let mut c = card.clone();
        c["text"] = Value::from(c["text"].as_str().unwrap().replacen("插眼0", "插眼1", 1));
        assert!(!f1(&c, &Value::Null));
        // 别的卡种
        let mut c = card.clone();
        c["kind"] = Value::from("lane");
        assert!(!f1(&c, &Value::Null));
        // 主体换成帧里有数据的玩家（同队 pid 6），文本照搬
        let mut c = card.clone();
        c["subjects"] = json!([6]);
        assert!(!f1(&c, &Value::Null));
        // 主体不在名册
        let mut c = card.clone();
        c["subjects"] = json!([11]);
        assert!(!f1(&c, &Value::Null));
        // 缺上下文时不放行
        assert!(!p2_f1_vision_card_of_unmapped_player(&DiffValues {
            expected: &card,
            actual: &Value::Null,
            actual_parent: None,
            cards: None,
            actual_roots: &[],
        }));
    }

    /// TS 卡不满足 P2-F1 谓词时不摘：Rust 少的那张卡照常以登记表外的长度差暴露
    #[test]
    fn should_flag_vision_card_kept_for_unmapped_player() {
        let mut golden: Value = serde_json::from_str(GOLDEN_A_REMAP_MISS).unwrap();
        let cards = golden["expected"]["timelineCards"].as_array_mut().unwrap();
        let card = cards
            .iter_mut()
            .find(|c| c["kind"] == "vision" && c["subjects"][0] == 7)
            .unwrap();
        card["text"] = Value::from(card["text"].as_str().unwrap().replacen("插眼0", "插眼1", 1));
        let report = check_golden(&golden).unwrap();
        let paths: Vec<&str> = report.unregistered().map(|d| d.path.as_str()).collect();
        assert!(paths.contains(&"timelineCards.length"), "{paths:?}");
        assert!(report.diffs.iter().all(|d| d.registered != Some("P2-F1")));
    }

    /// 摘卡后剩余视野卡与选卡按 TS 编号规则重编号：V8→V7…，失配玩家的单人选卡里不再有其视野卡
    #[test]
    fn should_renumber_vision_cards_and_selection_after_strip() {
        let g: Value = serde_json::from_str(GOLDEN_A_REMAP_MISS).unwrap();
        let (snapshot, tl) = (
            &g["expected"]["snapshot"],
            &g["expected"]["remappedTimeline"],
        );
        let mut cards = g["expected"]["timelineCards"].clone();
        let mut selection = g["expected"]["cardSelection"].clone();
        let removed = strip_p2_f1_cards(
            &mut cards,
            &mut selection,
            &[("snapshot", snapshot), ("remappedTimeline", tl)],
        );
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].expected["id"], "V7");
        let vision: Vec<(&str, i64)> = cards
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"] == "vision")
            .map(|c| {
                (
                    c["id"].as_str().unwrap(),
                    c["subjects"][0].as_i64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            vision,
            vec![
                ("V1", 1),
                ("V2", 2),
                ("V3", 3),
                ("V4", 4),
                ("V5", 5),
                ("V6", 6),
                ("V7", 8),
                ("V8", 9),
                ("V9", 10)
            ]
        );
        let ts_p7 = g["expected"]["cardSelection"]["players"]["7"]
            .as_array()
            .unwrap();
        let p7 = selection["players"]["7"].as_array().unwrap();
        assert_eq!(p7.len() + 1, ts_p7.len());
        assert!(!p7.contains(&Value::from("V7")));
        let ts_p8 = &g["expected"]["cardSelection"]["players"]["8"];
        assert!(ts_p8.as_array().unwrap().contains(&Value::from("V8")));
        assert!(selection["players"]["8"]
            .as_array()
            .unwrap()
            .contains(&Value::from("V7")));
    }

    /// 没有可摘的卡时原样不动
    #[test]
    fn should_leave_cards_untouched_without_unmapped_players() {
        let g: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let mut cards = g["expected"]["timelineCards"].clone();
        let mut selection = g["expected"]["cardSelection"].clone();
        let removed = strip_p2_f1_cards(
            &mut cards,
            &mut selection,
            &[
                ("snapshot", &g["expected"]["snapshot"]),
                ("remappedTimeline", &g["expected"]["remappedTimeline"]),
            ],
        );
        assert!(removed.is_empty());
        assert_eq!(cards, g["expected"]["timelineCards"]);
        assert_eq!(selection, g["expected"]["cardSelection"]);
    }

    /// F1 垫片：TS 黄金的 400 局已有对线卡与视野卡（不带垫片时 TS 按大乱斗处理、没有这两类），且 Rust 逐张一致
    #[test]
    fn should_reach_lane_and_vision_cards_in_queue_400_via_f1_shim() {
        let golden: Value = serde_json::from_str(GOLDEN_A_Q400).unwrap();
        let kinds: BTreeSet<&str> = golden["expected"]["timelineCards"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["kind"].as_str())
            .collect();
        assert!(
            kinds.contains("lane") && kinds.contains("vision"),
            "{kinds:?}"
        );
        assert_eq!(
            golden["expected"]["snapshot"]["modeContext"]["hasLanes"],
            Value::Bool(false)
        );
        let report = check_golden(&golden).unwrap();
        assert_eq!(report.unregistered().count(), 0);
    }

    /// F4 垫片：缺名黄金的死亡卡里，名字已是 F4 规则的结果（与 Rust 快照名一致）
    #[test]
    fn should_carry_f4_names_into_death_cards() {
        for text in [GOLDEN_A_NAMES, GOLDEN_A_APP_NAMES] {
            let golden: Value = serde_json::from_str(text).unwrap();
            let deaths: Vec<(i64, &str)> = golden["expected"]["timelineCards"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["kind"] == "death")
                .map(|c| {
                    (
                        c["subjects"][0].as_i64().unwrap(),
                        c["text"].as_str().unwrap(),
                    )
                })
                .collect();
            for (pid, shown) in [(3, "(玩家3)"), (7, "(旧召唤师名)"), (8, "(未知玩家)")]
            {
                let mine: Vec<&str> = deaths
                    .iter()
                    .filter(|(p, _)| *p == pid)
                    .map(|(_, t)| *t)
                    .collect();
                assert!(
                    !mine.is_empty(),
                    "{} 里 pid {pid} 没有死亡卡",
                    golden["name"]
                );
                for t in mine {
                    assert!(
                        t.contains(shown) && !t.contains('#') && !t.contains("undefined"),
                        "{} pid {pid}: {t}",
                        golden["name"]
                    );
                }
            }
        }
    }

    fn assert_golden_clean(text: &str) {
        let golden: Value = serde_json::from_str(text).expect("黄金是合法 JSON");
        let report = check_golden(&golden).expect("黄金可比对");
        let bad: Vec<&Diff> = report.unregistered().collect();
        assert!(
            bad.is_empty(),
            "{} 有 {} 处登记表外差异，前 10 处：{:#?}",
            report.name,
            bad.len(),
            &bad[..bad.len().min(10)]
        );
    }

    /// 登记表外为 0，且登记内差异按编号计数恰好等于 `pinned`（防止登记项悄悄多放行或修复失效）
    fn assert_registered_exactly(text: &str, pinned: &[(&str, usize)]) {
        assert_golden_clean(text);
        let golden: Value = serde_json::from_str(text).unwrap();
        let report = check_golden(&golden).unwrap();
        let mut got: std::collections::BTreeMap<&str, usize> = Default::default();
        for d in &report.diffs {
            *got.entry(d.registered.unwrap()).or_default() += 1;
        }
        let want: std::collections::BTreeMap<&str, usize> = pinned.iter().copied().collect();
        assert_eq!(got, want, "{} 的登记内差异与钉住的不符", report.name);
    }

    #[test]
    fn should_match_ts_golden_regression_a() {
        assert_registered_exactly(GOLDEN_A, &[("P1-F3", 16), ("P2-F2", 48)]);
    }

    #[test]
    fn should_match_ts_golden_regression_b() {
        assert_registered_exactly(GOLDEN_B, &[("P1-F3", 16), ("P2-F2", 68)]);
    }

    /// 回归局 A 改 queueId=400 后由 TS 实生成的黄金：F1 全部生效
    #[test]
    fn should_match_ts_golden_regression_a_queue_400() {
        assert_registered_exactly(
            GOLDEN_A_Q400,
            &[("P1-F1", 32), ("P1-F3", 16), ("P2-F2", 48)],
        );
    }

    /// 回归局 A 删掉三名玩家的部分名字字段后由 TS 实生成的黄金：F4 全部生效
    /// app 形状、空串名字：TS 拼出 "玩家3#"、"#"、"#0000"；app Stats 无视野字段，F3 不出现
    #[test]
    fn should_match_ts_golden_regression_a_app_blank_names() {
        assert_registered_exactly(GOLDEN_A_APP_NAMES, &[("P1-F4", 12), ("P2-F2", 48)]);
    }

    #[test]
    fn should_match_ts_golden_regression_a_missing_names() {
        assert_registered_exactly(
            GOLDEN_A_NAMES,
            &[("P1-F3", 16), ("P1-F4", 12), ("P2-F2", 48)],
        );
    }

    /// 回归局 A 的 remap 失配变体：TS 给失配玩家出的全 0 视野卡由 P2-F1 摘掉，其余卡逐张一致
    #[test]
    fn should_match_ts_golden_regression_a_remap_miss() {
        assert_registered_exactly(
            GOLDEN_A_REMAP_MISS,
            &[("P1-F3", 16), ("P2-F1", 1), ("P2-F2", 44)],
        );
    }

    #[test]
    fn should_detect_injected_mutation() {
        let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let kda = golden["expected"]["snapshot"]["players"][0]["kda"]
            .as_f64()
            .unwrap();
        golden["expected"]["snapshot"]["players"][0]["kda"] = Value::from(kda + 0.01);
        golden["expected"]["snapshot"]["teams"][0]["result"] = Value::from("平局");
        let report = check_golden(&golden).unwrap();
        let paths: Vec<&str> = report.unregistered().map(|d| d.path.as_str()).collect();
        assert!(paths.contains(&"snapshot.players[0].kda"), "{paths:?}");
        assert!(paths.contains(&"snapshot.teams[0].result"), "{paths:?}");
    }

    #[test]
    fn should_reject_unknown_golden_version() {
        let err = check_golden(&json!({ "version": 99, "kind": "lcu", "name": "x" })).unwrap_err();
        assert!(err.contains("版本"), "{err}");
    }
}
