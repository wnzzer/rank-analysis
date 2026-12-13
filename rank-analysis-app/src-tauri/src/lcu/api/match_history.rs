//! # LCU 对局记录 API
//!
//! 对应 `lol-match-history`：按 PUUID/「me」分页获取对局列表；支持详情增强与中文信息。

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use crate::ai_review::{prompt::plain_score::percentile_of, REMAKE_MAX_SECONDS};
use crate::lcu::api::model::{Participant, ParticipantIdentity};
use crate::match_analysis::scoring::baseline::{
    baseline_queue, cell_key, lookup_thresholds, position_key, z_score, DEFAULT_SCORING_DATA,
};
use crate::match_analysis::scoring::metrics::Metric;
use crate::match_analysis::snapshot::SnapshotPlayer;
use crate::match_analysis::{analyze, from_lcu, input::LcuGame, NameTable};
use moka::future::Cache;
use serde::{Deserialize, Serialize};

use crate::lcu::{api::game_detail::GameDetail, util::http::lcu_get};

/// 解析队列中文名：LCU 队列表 → 硬编码表 → 按 `gameMode` 兜底。
///
/// 前两级由 [`game_queue::queue_name`] 统一处理（运行时表优先、硬编码兜底）。
///
/// 斗魂竞技场（CHERRY）历经多个 queueId 变种（1700/1710/1810/1820 ...），
/// 与其逐个枚举追新，不如以 LCU 给的 `gameMode == "CHERRY"` 作为权威兜底。
pub(crate) fn resolve_queue_name_cn(queue_id: i32, game_mode: &str) -> String {
    if let Ok(id) = u32::try_from(queue_id) {
        if let Some(s) = crate::lcu::api::game_queue::queue_name(id) {
            return s;
        }
    }
    // queueId 未收录时按 gameMode 兜底——新变种层出不穷，宁可给个模式级名字
    // 也不要在卡片上顶着刺眼的"未知"。
    match game_mode {
        "CHERRY" => "斗魂竞技场".to_string(),
        "ARAM" => "极地大乱斗".to_string(),
        "URF" => "无限火力".to_string(),
        "NEXUSBLITZ" => "极限闪击".to_string(),
        "PRACTICETOOL" => "训练模式".to_string(),
        "TUTORIAL" => "新手教程".to_string(),
        "CLASSIC" => "召唤师峡谷".to_string(),
        _ => "未知".to_string(),
    }
}

/// 对局记录响应：平台 ID、索引范围、对局列表。
#[derive(Serialize, Deserialize, Debug, Default, Clone)]
pub struct MatchHistory {
    #[serde(rename = "platformId")]
    pub platform_id: String,
    #[serde(rename = "begIndex", default)] // 手动添加的字段，便于后续筛序
    pub beg_index: i32,
    #[serde(rename = "endIndex", default)] // 手动添加的字段，便于后续筛序
    pub end_index: i32,
    pub games: GamesWrapper,
}

/// 对局列表包装（LCU 返回格式）。
#[derive(Serialize, Deserialize, Debug, Default, Clone)]
pub struct GamesWrapper {
    pub games: Vec<Game>,
}

/// 单场对局摘要：ID、时间、时长、模式、队列、参与者等；可附带 game_detail 与中文名。
#[derive(Serialize, Deserialize, Debug, Default, Clone)]
pub struct Game {
    #[serde(rename = "mvp", default)] // 计算出的是否是本局的MVp
    pub mvp: String,
    #[serde(
        rename = "quickScores",
        default,
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub quick_scores: HashMap<i64, QuickScore>,
    #[serde(rename = "queueName", default)]
    pub queue_name: String, // 中文名，对queueId的中文翻译

    /// 对局详情（10 人完整数据）；与对局详情缓存共享同一份，故用 `Arc`。
    #[serde(rename = "gameDetail", default)]
    pub game_detail: Arc<GameDetail>,
    #[serde(rename = "gameId")]
    pub game_id: i64,
    #[serde(rename = "gameCreationDate")]
    pub game_creation_date: String,
    #[serde(rename = "gameDuration")]
    pub game_duration: i32,
    #[serde(rename = "gameMode")]
    pub game_mode: String,
    #[serde(rename = "gameType")]
    pub game_type: String,
    #[serde(rename = "mapId")]
    pub map_id: i32,
    #[serde(rename = "queueId")]
    pub queue_id: i32,

    #[serde(rename = "platformId")]
    pub platform_id: String,
    #[serde(rename = "participantIdentities")]
    pub participant_identities: Vec<ParticipantIdentity>,
    pub participants: Vec<Participant>,
}
/// 按 puuid 缓存的整包战绩（0..=[`MAX_CACHE_END`]）。
///
/// 值用 `Arc` 包裹：命中时只复制指针，再由 [`MatchHistory::slice_page`] 切出调用方
/// 要的那一页——否则每次命中都要深拷贝整包 50 场。存活时间按对局管理，见
/// [`crate::game_cache`]。
static MATCH_HISTORY_CACHE: LazyLock<Cache<String, Arc<MatchHistory>>> = LazyLock::new(|| {
    Cache::builder()
        .expire_after(crate::game_cache::GameScopedExpiry)
        .max_capacity(50)
        .build()
});

/// 清空战绩列表缓存（由 [`crate::game_cache::invalidate_all`] 在换局时调用）。
pub fn invalidate_cache() {
    MATCH_HISTORY_CACHE.invalidate_all();
}

/// LCU 整包缓存窗口上限（0..=49 共 50 场）。
///
/// 冷 puuid 的首个请求必须覆盖到此索引（见 [`MatchHistory::get_by_puuid`]），
/// 且这也是 LCU 能可靠提供的历史深度上限——首拉 50 场后区间参数即被忽略。
const MAX_CACHE_END: i32 = 49;

impl MatchHistory {
    /// 内部：按 PUUID 与索引范围请求 LCU 对局列表。
    ///
    /// ⚠️ LCU 按 puuid 整包缓存该端点结果：冷 puuid 的**首个请求区间决定它缓存
    /// 几场**，之后 begIndex/endIndex 被忽略、永远整包返回缓存内容（真机实测）。
    /// 因此对可能未被 LCU 缓存过的 puuid，首个请求必须是 0..=[`MAX_CACHE_END`]
    /// 全量——保持本函数私有，外部一律走 [`Self::get_match_history_by_puuid`]。
    async fn get_by_puuid(puuid: &str, begin_index: i32, end_index: i32) -> Result<Self, String> {
        let uri = format!(
            "lol-match-history/v1/products/lol/{}/matches?begIndex={}&endIndex={}",
            puuid, begin_index, end_index
        );
        log::info!("build url {}", uri);

        // 失败原先静默上抛，线上「查不了战绩」在日志里无迹可查（#183）
        lcu_get::<Self>(&uri).await.inspect_err(|e| {
            log::warn!(
                "Fetch match history failed ({}..={}): {}",
                begin_index,
                end_index,
                e
            )
        })
    }

    /// 按 PUUID 与索引范围获取对局记录。
    ///
    /// 无论调用方要哪一页，实际打 LCU 的永远是 0..=[`MAX_CACHE_END`] 整包
    /// （Moka 缓存，存活时间见 [`crate::game_cache`]），再本地切片出请求页；超出窗口的区间被 clamp，
    /// 起始越界得到空页让前端翻页自然终止。
    pub async fn get_match_history_by_puuid(
        puuid: &str,
        beg_index: i32,
        end_index: i32,
    ) -> Result<MatchHistory, String> {
        log::info!(
            "Fetching match history for PUUID: {}, Begin Index: {}, End Index: {}",
            puuid,
            beg_index,
            end_index
        );

        if beg_index < 0 || end_index < 0 {
            return Err("索引不能为负数".to_string());
        }
        if beg_index > end_index {
            return Err("开始索引不能大于结束索引".to_string());
        }

        // ⚠️ 这里绝不按调用方区间直连 LCU：冷 puuid 会被小区间/深分页请求把
        // LCU 缓存钉死在错误大小，warm puuid 则无视区间整包返回（真机实测，
        // 见 get_by_puuid 注释）。此前 end_index > 49 时直接透传，曾导致战绩页
        // 深翻页（50-59）拿回整包 0-49 重复数据。窗口外的历史 LCU 无法可靠
        // 提供，一律 clamp 进 0..=MAX_CACHE_END，深翻页切出空页终止。
        let end_in_window = end_index.min(MAX_CACHE_END);

        let history = MATCH_HISTORY_CACHE
            .try_get_with(puuid.to_string(), async {
                MatchHistory::get_by_puuid(puuid, 0, MAX_CACHE_END)
                    .await
                    .map(Arc::new)
            })
            .await
            .map_err(|e| e.to_string())?;

        Ok(Self::slice_page(
            &history,
            beg_index as usize,
            end_in_window as usize,
        ))
    }

    /// 从整包缓存切出请求页 `[beg_index, end_index]`（闭区间），越界自动截断。
    ///
    /// 缓存的 0..=[`MAX_CACHE_END`] 包在玩家总场次不足 50 时已是其全部历史，
    /// 此时重拉 LCU 只会拿回整包（warm puuid 的区间参数被忽略，见
    /// [`Self::get_by_puuid`]），曾导致翻页内容整包重复——一律本地切片。
    /// 起始索引越界时返回空页而非报错，让前端翻页自然终止。
    fn slice_page(history: &MatchHistory, beg_index: usize, end_index: usize) -> MatchHistory {
        let total = history.games.games.len();
        let end = std::cmp::min(end_index + 1, total);
        let beg = std::cmp::min(beg_index, end);
        MatchHistory {
            platform_id: history.platform_id.clone(),
            beg_index: history.beg_index,
            end_index: history.end_index,
            games: GamesWrapper {
                games: history.games.games[beg..end].to_vec(),
            },
        }
    }

    /// 为每条对局拉取详情（game_detail）并写入。
    pub async fn enrich_game_detail(&mut self) -> Result<(), String> {
        if self.games.games.is_empty() {
            return Ok(());
        }

        let futures = self.games.games.iter_mut().map(|game| async move {
            match GameDetail::get_game_detail_by_id(&game.game_id).await {
                Ok(detail) => {
                    game.game_detail = detail;
                }
                Err(e) => {
                    log::warn!("Failed to get game detail for {}: {}", game.game_id, e);
                }
            }
        });

        futures::future::join_all(futures).await;

        Ok(())
    }

    /// 为每条对局填充队列中文名（queue_name）。
    pub fn enrich_info_cn(&mut self) -> Result<(), String> {
        if self.games.games.is_empty() {
            return Ok(());
        }
        for game in &mut self.games.games {
            game.queue_name = resolve_queue_name_cn(game.queue_id, &game.game_mode);
        }

        Ok(())
    }

    /// Calculate contribution rates (gold, damage dealt to champions, damage taken, heal) for the first participant (assumed "me") in each game.
    /// Mirrors the provided Go logic `calculateRate`.
    pub fn calculate(&mut self) -> Result<(), String> {
        if self.games.games.is_empty() {
            return Ok(());
        }
        for game in &mut self.games.games {
            // Need participants to proceed
            if game.participants.is_empty() || game.game_detail.participants.is_empty() {
                continue;
            }

            let team_id = game.participants[0].team_id;
            // CHERRY/斗魂的 teamId 是 9 人大组(100/200)，每个大组实际包含 3 个 subteam。
            // 占比必须按 stats.playerSubteamId(1~8)分 2~3 人小队累加，否则分母被放大 3 倍。
            let is_cherry = game.game_mode == "CHERRY";
            let my_subteam = game.participants[0].stats.player_subteam_id;

            // Use i64 for intermediate sums to avoid potential overflow (though unlikely with typical values)
            let mut total_gold_earned: i64 = 0;
            let mut total_damage_dealt_to_champions: i64 = 0;
            let mut total_damage_taken: i64 = 0;
            let mut total_heal: i64 = 0;

            for p in &game.game_detail.participants {
                let same_team = if is_cherry && my_subteam > 0 {
                    p.stats.player_subteam_id == my_subteam
                } else {
                    p.team_id == team_id
                };
                if same_team {
                    total_gold_earned += p.stats.gold_earned as i64;
                    total_damage_dealt_to_champions +=
                        p.stats.total_damage_dealt_to_champions as i64;
                    total_damage_taken += p.stats.total_damage_taken as i64;
                    total_heal += p.stats.total_heal as i64;
                }
            }

            // Avoid division by zero; if any total is zero set to 1 (same as Go code initializing with 1) so rate becomes 0 or 100 appropriately.
            if total_gold_earned == 0 {
                total_gold_earned = 1;
            }
            if total_damage_dealt_to_champions == 0 {
                total_damage_dealt_to_champions = 1;
            }
            if total_damage_taken == 0 {
                total_damage_taken = 1;
            }
            if total_heal == 0 {
                total_heal = 1;
            }

            let my_stats = &mut game.participants[0].stats;
            let my_gold = my_stats.gold_earned as f64;
            let my_damage_dealt = my_stats.total_damage_dealt_to_champions as f64;
            let my_damage_taken = my_stats.total_damage_taken as f64;
            let my_heal = my_stats.total_heal as f64;

            my_stats.gold_earned_rate = ((my_gold / total_gold_earned as f64) * 100.0) as i32;
            my_stats.damage_dealt_to_champions_rate =
                ((my_damage_dealt / total_damage_dealt_to_champions as f64) * 100.0) as i32;
            my_stats.damage_taken_rate =
                ((my_damage_taken / total_damage_taken as f64) * 100.0) as i32;
            my_stats.heal_rate = ((my_heal / total_heal as f64) * 100.0) as i32;

            game.calculate_scores();
        }

        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct QuickScore {
    pub rating: f64,
    pub label: String,
    pub award: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<DamageComparison>,
    /// 参团率（0~100）；斗魂竞技场的队伍击杀口径不同，为 `None`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participation: Option<f64>,
    /// 视野得分；对局数据未提供时为 `None`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<i64>,
    /// 队内名次；斗魂竞技场或队伍不足两人时为 `None`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<TeamStanding>,
}

/// 玩家各项数据的队内名次
///
/// 名次从 1 起，数值越大名次越靠前；数值相同则并列同一名次。
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TeamStanding {
    /// 队伍人数，前端据此判断「队内垫底」
    pub size: u8,
    pub damage: u8,
    pub gold: u8,
    pub participation: u8,
    pub taken: u8,
    pub heal: u8,
    /// 任一队友缺视野得分时不排名
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<u8>,
    /// 战绩卡第三格展示的指标：`participation` / `taken` / `heal` / `vision`
    pub highlight: String,
}

/// 计算玩家的队内名次，并挑出战绩卡第三格展示的指标
///
/// # 参数
/// - `player`: 被评价的玩家
/// - `team`: 同队全部玩家（含 `player` 本人）
///
/// # 行为
/// - 队伍不足两人时返回 `None`，单人无名次可言
/// - 第三格在参团、承伤、治疗、视野里取名次最靠前的一项；并列时按此顺序取前者
/// - 数值为 0 的承伤、治疗、视野不参与挑选，避免「全队都是 0 所以并列第 1」
fn team_standing(player: &SnapshotPlayer, team: &[&SnapshotPlayer]) -> Option<TeamStanding> {
    if team.len() < 2 {
        return None;
    }
    let rank = |value: fn(&SnapshotPlayer) -> f64| {
        1 + team
            .iter()
            .filter(|mate| value(mate) > value(player))
            .count() as u8
    };
    let participation = rank(|p| p.kill_participation);
    let taken = rank(|p| p.taken as f64);
    let heal = rank(|p| p.heal as f64);
    let vision = team
        .iter()
        .all(|mate| mate.ward_score.is_some())
        .then(|| rank(|p| p.ward_score.unwrap_or(0) as f64));
    let highlight = [
        ("participation", Some(participation), true),
        ("taken", Some(taken), player.taken > 0),
        ("heal", Some(heal), player.heal > 0),
        ("vision", vision, player.ward_score.unwrap_or(0) > 0),
    ]
    .into_iter()
    .filter(|(_, _, eligible)| *eligible)
    .filter_map(|(name, rank, _)| rank.map(|rank| (name, rank)))
    .min_by_key(|(_, rank)| *rank)
    .map_or("participation", |(name, _)| name);
    Some(TeamStanding {
        size: team.len() as u8,
        damage: rank(|p| p.damage as f64),
        gold: rank(|p| p.gold as f64),
        participation,
        taken,
        heal,
        vision,
        highlight: highlight.to_owned(),
    })
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DamageComparison {
    pub baseline: f64,
    pub relative: f64,
    pub band: String,
    pub laned: bool,
}

fn damage_comparison(
    player: &SnapshotPlayer,
    queue_id: i64,
    laned: bool,
) -> Option<DamageComparison> {
    let position = position_key(player.team_position, laned);
    if player.gold <= 0 || player.damage < 0 || (laned && position == "*") {
        return None;
    }
    let key = cell_key(
        baseline_queue(queue_id)?,
        position,
        &player.champion_id.to_string(),
    );
    let cell = DEFAULT_SCORING_DATA.baseline.cells.get(&key)?;
    let stats = *cell.metrics.get(Metric::DamagePerGold.as_str())?;
    if stats.mean <= 0.0 {
        return None;
    }
    let actual = player.damage as f64 / player.gold as f64;
    let deviation = z_score(Some(actual), Some(stats))?;
    let band = if deviation >= 0.5 {
        "high"
    } else if deviation <= -0.5 {
        "low"
    } else {
        "normal"
    };
    Some(DamageComparison {
        baseline: stats.mean * 100.0,
        relative: (actual / stats.mean - 1.0) * 100.0,
        band: band.to_owned(),
        laned,
    })
}

fn quick_summary(player: &SnapshotPlayer, arena: bool) -> String {
    if arena || player.gold <= 0 {
        return format!(
            "本局打出 {} 点英雄伤害，承受 {} 点伤害。",
            player.damage, player.taken
        );
    }
    if player.damage_taken_share >= player.damage_share + 10.0 {
        return format!(
            "占全队 {:.1}% 的经济，承担了 {:.1}% 的伤害，送出 {} 次助攻。",
            player.gold_share, player.damage_taken_share, player.assists
        );
    }
    format!(
        "占全队 {:.1}% 的经济，打出了 {:.1}% 的英雄伤害。",
        player.gold_share, player.damage_share
    )
}

impl Game {
    pub(crate) fn calculate_scores(&mut self) {
        self.mvp.clear();
        self.quick_scores.clear();
        if i64::from(self.game_duration) < REMAKE_MAX_SECONDS
            || self.game_detail.participants.is_empty()
        {
            return;
        }
        let Ok(game) = LcuGame::from_app_game(self) else {
            return;
        };
        let analysis = analyze(&from_lcu(
            &game,
            None,
            &NameTable::default(),
            game.queried_puuid(),
        ));
        let snapshot = &analysis.snapshot;
        let mut best = [None, None];
        let arena = snapshot.game_mode == "CHERRY";
        for (player, score) in snapshot.players.iter().zip(&analysis.scores) {
            // 斗魂的 teamId 是 9 人大组，不是真实小队，名次没有意义
            let standing = (!arena)
                .then(|| {
                    let team: Vec<_> = snapshot
                        .players
                        .iter()
                        .filter(|mate| mate.team_id == player.team_id)
                        .collect();
                    team_standing(player, &team)
                })
                .flatten();
            let cell = lookup_thresholds(
                &DEFAULT_SCORING_DATA.thresholds,
                snapshot.queue_id,
                player.team_position,
                snapshot.mode_context.has_lanes,
                false,
            );
            let rating = percentile_of(score.total, &cell.total) / 10.0;
            let id = player.participant_id;
            let candidate = (rating, score.total, std::cmp::Reverse(id));
            let leader = &mut best[usize::from(player.win)];
            if Some(candidate) > *leader {
                *leader = Some(candidate);
            }
            self.quick_scores.insert(
                id,
                QuickScore {
                    rating,
                    label: score.label.as_str().to_owned(),
                    award: String::new(),
                    summary: quick_summary(player, arena),
                    comparison: damage_comparison(
                        player,
                        snapshot.queue_id,
                        snapshot.mode_context.has_lanes,
                    ),
                    // 击杀与助攻之和理论上不超过队伍击杀，异常数据时封顶
                    participation: (!arena).then(|| player.kill_participation.min(100.0)),
                    vision: player.ward_score,
                    standing,
                },
            );
        }
        for (winner, award) in best.into_iter().zip(["SVP", "MVP"]) {
            if let Some((_, _, std::cmp::Reverse(id))) = winner {
                if let Some(score) = self.quick_scores.get_mut(&id) {
                    score.award = award.to_owned();
                }
                if self
                    .participants
                    .first()
                    .is_some_and(|player| i64::from(player.participant_id) == id)
                {
                    self.mvp = award.to_owned();
                }
            }
        }
    }
}

#[cfg(test)]
mod mvp_score_tests {
    use super::*;
    use crate::lcu::api::model::Stats;

    /// 测试造数：kda=(击杀,死亡,助攻)，econ=(输出,承伤,金币,补刀,推塔)
    fn stats(kda: (i32, i32, i32), econ: (i32, i32, i32, i32, i32), win: bool) -> Stats {
        Stats {
            kills: kda.0,
            deaths: kda.1,
            assists: kda.2,
            total_damage_dealt_to_champions: econ.0,
            total_damage_taken: econ.1,
            gold_earned: econ.2,
            total_minions_killed: econ.3,
            damage_dealt_to_turrets: econ.4,
            win,
            ..Default::default()
        }
    }

    fn part(id: i32, team: i32, s: Stats) -> Participant {
        Participant {
            participant_id: id,
            team_id: team,
            champion_id: 1,
            spell1_id: 0,
            spell2_id: 0,
            stats: s,
        }
    }

    /// 场景：无死亡低伤"蹭分型"(10/0/8, KDA 18) vs 真核 carry(9/2/15, 全场最高
    /// 输出/承伤/经济/补刀/推塔)。旧的纯 KDA 公式会选前者——新综合评分应选 carry。
    fn farmer() -> Participant {
        part(
            1,
            100,
            stats((10, 0, 8), (8_000, 5_000, 9_000, 100, 0), true),
        )
    }
    fn carry() -> Participant {
        part(
            2,
            100,
            stats((9, 2, 15), (40_000, 30_000, 15_000, 200, 5_000), true),
        )
    }
    fn loser() -> Participant {
        part(
            6,
            200,
            stats((3, 8, 4), (12_000, 20_000, 8_000, 120, 500), false),
        )
    }

    fn game_with_me(me: Participant) -> MatchHistory {
        let mut game = Game {
            game_mode: "CLASSIC".to_string(),
            game_duration: 1800,
            queue_id: 420,
            map_id: 11,
            participants: vec![me],
            ..Default::default()
        };
        std::sync::Arc::make_mut(&mut game.game_detail).participants =
            vec![farmer(), carry(), loser()];
        MatchHistory {
            games: GamesWrapper { games: vec![game] },
            ..Default::default()
        }
    }

    #[test]
    fn remake_or_missing_detail_has_no_rating() {
        let mut game = game_with_me(carry()).games.games.remove(0);
        game.game_duration = 299;
        game.calculate_scores();
        assert!(game.quick_scores.is_empty());
        game.game_duration = 1800;
        game.game_detail = Default::default();
        game.calculate_scores();
        assert!(game.quick_scores.is_empty());
    }

    #[test]
    fn comparison_requires_exact_champion_and_position_with_valid_gold() {
        use crate::match_analysis::position::TeamPosition;
        let game = LcuGame::from_app_game(&game_with_me(carry()).games.games[0]).unwrap();
        let mut player = analyze(&from_lcu(&game, None, &NameTable::default(), None))
            .snapshot
            .players
            .remove(1);
        player.champion_id = 101;
        player.team_position = TeamPosition::Bottom;
        player.damage = 0;
        let low = damage_comparison(&player, 420, true).unwrap();
        assert_eq!(low.band, "low");
        assert_eq!(low.relative, -100.0);
        player.damage = (player.gold as f64 * low.baseline / 100.0).round() as i64;
        assert_eq!(
            damage_comparison(&player, 420, true).unwrap().band,
            "normal"
        );
        player.damage *= 3;
        assert_eq!(damage_comparison(&player, 420, true).unwrap().band, "high");
        assert!(damage_comparison(&player, 1700, false).is_none());
        player.gold = 0;
        assert!(damage_comparison(&player, 420, true).is_none());
        player.gold = 15000;
        player.champion_id = 999999;
        assert!(damage_comparison(&player, 420, true).is_none());
        player.team_position = TeamPosition::Unknown;
        assert!(damage_comparison(&player, 420, true).is_none());
    }

    #[test]
    fn quick_scores_cover_every_player_without_timeline() {
        let mut history = game_with_me(carry());
        history.calculate().unwrap();
        let scores = &history.games.games[0].quick_scores;
        assert_eq!(scores.len(), 3);
        assert!(scores[&2].rating >= scores[&1].rating);
        assert_eq!(scores[&2].award, "MVP");
        assert_eq!(scores[&6].award, "SVP");
        assert_eq!(
            scores[&2].summary,
            "占全队 62.5% 的经济，打出了 83.3% 的英雄伤害。"
        );
        assert!(scores
            .values()
            .all(|score| (0.0..=10.0).contains(&score.rating)));
    }

    #[test]
    fn summary_highlights_tanking_and_avoids_arena_team_shares() {
        let mut game = game_with_me(farmer()).games.games.remove(0);
        Arc::make_mut(&mut game.game_detail).participants[0]
            .stats
            .total_damage_taken = 60_000;
        game.calculate_scores();
        assert!(game.quick_scores[&1]
            .summary
            .contains("承担了 66.7% 的伤害，送出 8 次助攻"));
        game.game_mode = "CHERRY".to_owned();
        game.queue_id = 1700;
        game.calculate_scores();
        assert!(!game.quick_scores[&1].summary.contains("全队"));
        assert!(game.quick_scores[&1].comparison.is_none());
    }

    #[test]
    fn standing_ranks_within_team_and_skips_solo_or_arena() {
        let mut game = game_with_me(carry()).games.games.remove(0);
        game.calculate_scores();
        let carry = game.quick_scores[&2].standing.clone().unwrap();
        assert_eq!((carry.size, carry.damage, carry.gold), (2, 1, 1));
        let farmer = game.quick_scores[&1].standing.clone().unwrap();
        assert_eq!((farmer.damage, farmer.gold, farmer.taken), (2, 2, 2));
        assert!(
            game.quick_scores[&6].standing.is_none(),
            "队里只有一人时不排名"
        );
        assert_eq!(
            game.quick_scores[&2].participation,
            Some(100.0),
            "异常数据封顶 100"
        );
        game.game_mode = "CHERRY".to_owned();
        game.queue_id = 1700;
        game.calculate_scores();
        assert!(game
            .quick_scores
            .values()
            .all(|score| score.standing.is_none() && score.participation.is_none()));
    }

    #[test]
    fn highlight_prefers_best_rank_then_participation_and_ignores_zero_values() {
        let game = LcuGame::from_app_game(&game_with_me(carry()).games.games[0]).unwrap();
        let players = analyze(&from_lcu(&game, None, &NameTable::default(), None))
            .snapshot
            .players;
        let mut me = players[0].clone();
        let mut mate = players[1].clone();
        let pick =
            |me: &SnapshotPlayer, mate: &SnapshotPlayer| team_standing(me, &[me, mate]).unwrap();
        // 参团、承伤并列第 1：取参团
        (me.kill_participation, mate.kill_participation) = (80.0, 40.0);
        (me.taken, mate.taken) = (30_000, 10_000);
        (me.heal, mate.heal) = (0, 0);
        (me.ward_score, mate.ward_score) = (None, None);
        let standing = pick(&me, &mate);
        assert_eq!(standing.highlight, "participation");
        assert_eq!(standing.vision, None, "缺视野得分时不排名");
        assert_eq!(standing.heal, 1, "数值相同并列第 1");
        // 参团落后、承伤第 1：取承伤；治疗全队为 0 虽并列第 1 但不参与挑选
        me.kill_participation = 20.0;
        assert_eq!(pick(&me, &mate).highlight, "taken");
        // 只有视野领先
        (me.taken, mate.taken) = (5_000, 10_000);
        (me.ward_score, mate.ward_score) = (Some(60), Some(20));
        let standing = pick(&me, &mate);
        assert_eq!(
            (standing.highlight.as_str(), standing.vision),
            ("vision", Some(1))
        );
        // 各项都落后：回到参团
        me.ward_score = Some(5);
        assert_eq!(pick(&me, &mate).highlight, "participation");
    }

    #[test]
    fn calculate_marks_composite_best_as_mvp() {
        let mut mh = game_with_me(carry());
        mh.calculate().unwrap();
        assert_eq!(
            mh.games.games[0].mvp, "MVP",
            "综合评分最高的 carry 应为 MVP"
        );
    }

    #[test]
    fn calculate_denies_mvp_to_kda_farmer() {
        let mut mh = game_with_me(farmer());
        mh.calculate().unwrap();
        // 旧纯 KDA 公式下 farmer(KDA 18)会拿 MVP；新公式下它不是综合最高分
        assert_eq!(mh.games.games[0].mvp, "", "纯蹭 KDA 不应再拿 MVP");
    }

    #[test]
    fn calculate_marks_loser_best_as_svp() {
        let mut mh = game_with_me(loser());
        mh.calculate().unwrap();
        assert_eq!(
            mh.games.games[0].mvp, "SVP",
            "败方唯一玩家即败方最高分，应为 SVP"
        );
    }
}

#[cfg(test)]
mod slice_page_tests {
    use super::*;

    /// 造一个含 n 场对局的整包缓存，game_id 依次为 0..n。
    fn history_of(n: i64) -> MatchHistory {
        MatchHistory {
            platform_id: "TJ100".to_string(),
            games: GamesWrapper {
                games: (0..n)
                    .map(|id| Game {
                        game_id: id,
                        ..Default::default()
                    })
                    .collect(),
            },
            ..Default::default()
        }
    }

    fn ids(mh: &MatchHistory) -> Vec<i64> {
        mh.games.games.iter().map(|g| g.game_id).collect()
    }

    #[test]
    fn slices_requested_page_within_range() {
        let page = MatchHistory::slice_page(&history_of(15), 0, 9);
        assert_eq!(ids(&page), (0..10).collect::<Vec<_>>());
    }

    /// Bug 场景：15 场玩家翻第 2 页（10..19）——应返回尾部 5 场，
    /// 而不是重拉 LCU 拿回整包 15 场导致翻页内容重复。
    #[test]
    fn clamps_tail_page_past_total() {
        let page = MatchHistory::slice_page(&history_of(15), 10, 19);
        assert_eq!(ids(&page), (10..15).collect::<Vec<_>>());
    }

    /// 恰好 10 场的玩家翻第 2 页：起始索引已越界，应返回空页
    /// （前端 noMoreMatches 依赖 games.length < 10 终止翻页），而非报错。
    #[test]
    fn returns_empty_page_when_beg_past_total() {
        let page = MatchHistory::slice_page(&history_of(10), 10, 19);
        assert!(ids(&page).is_empty());
    }

    /// 深翻页（第 6 页 50..59 会被 clamp 成 50..49）超出 LCU 可靠窗口：
    /// 应得空页终止翻页，而非旧行为直连 LCU 拿回整包重复数据。
    #[test]
    fn returns_empty_page_beyond_cache_window() {
        let page = MatchHistory::slice_page(&history_of(50), 50, 49);
        assert!(ids(&page).is_empty());
    }

    /// 零场次新号请求 0..49：应返回空页而非报错（rank 页等调用方 beg 恒为 0）。
    #[test]
    fn returns_empty_for_zero_game_account() {
        let page = MatchHistory::slice_page(&history_of(0), 0, 49);
        assert!(ids(&page).is_empty());
    }

    /// 整包顶层字段（platform_id 等）应随切片保留。
    #[test]
    fn keeps_top_level_fields() {
        let page = MatchHistory::slice_page(&history_of(15), 10, 19);
        assert_eq!(page.platform_id, "TJ100");
    }
}

#[cfg(test)]
mod queue_name_tests {
    use super::resolve_queue_name_cn;

    #[test]
    fn known_queue_id_resolves_directly() {
        assert_eq!(resolve_queue_name_cn(420, "CLASSIC"), "单双排");
        assert_eq!(resolve_queue_name_cn(1700, "CHERRY"), "斗魂竞技场");
    }

    #[test]
    fn unknown_cherry_variant_falls_back_to_arena_name() {
        // 1710 / 1810 / 1820 等新斗魂变种没收录进 QUEUE_ID_TO_CN，
        // 但 LCU 仍把 gameMode 标成 CHERRY —— 应当兜底成"斗魂竞技场"而非"未知"。
        assert_eq!(resolve_queue_name_cn(1710, "CHERRY"), "斗魂竞技场");
        assert_eq!(resolve_queue_name_cn(1810, "CHERRY"), "斗魂竞技场");
        assert_eq!(resolve_queue_name_cn(9999, "CHERRY"), "斗魂竞技场");
    }

    #[test]
    fn unknown_queue_falls_back_to_game_mode_name() {
        // 未收录 queueId 按 gameMode 给模式级名字，不再顶着"未知"
        assert_eq!(resolve_queue_name_cn(99999, "CLASSIC"), "召唤师峡谷");
        assert_eq!(resolve_queue_name_cn(99999, "ARAM"), "极地大乱斗");
        assert_eq!(resolve_queue_name_cn(99999, "URF"), "无限火力");
        // gameMode 也未知时才落到"未知"
        assert_eq!(resolve_queue_name_cn(99999, ""), "未知");
        assert_eq!(resolve_queue_name_cn(99999, "SOMETHING_NEW"), "未知");
    }

    #[test]
    fn newly_mapped_queue_ids_resolve() {
        assert_eq!(resolve_queue_name_cn(480, "CLASSIC"), "快速匹配");
        assert_eq!(resolve_queue_name_cn(870, "CLASSIC"), "人机(入门)");
        // 真机实测：训练模式 queueId=3140 / gameMode=PRACTICETOOL（此前显示"未知"）
        assert_eq!(resolve_queue_name_cn(3140, "PRACTICETOOL"), "训练模式");
        assert_eq!(resolve_queue_name_cn(99999, "PRACTICETOOL"), "训练模式");
    }
}
