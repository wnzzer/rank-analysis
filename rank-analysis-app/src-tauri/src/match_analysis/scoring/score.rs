//! # 打分主流程（TS `scoring/scorePlayers.ts`、`scoring/match.ts`）
//!
//! 流程：每个指标查基准（英雄格 → 位置格 → 队列格，查不到用本局相对统计）→ z → 分项 →
//! 按位置权重加总 → 队友对线分 + 本人阵亡归责得减责证据 → 阈值格 → 标签。纯函数；输出顺序与输入一致。
//!
//! 另有两处输入装配：快照 → 打分输入（`score_snapshot`，app 路径）与 SGP SUMMARY → 打分输入
//! （[`scoring_inputs_from_summary`]，TS 基线管线 `scripts/baseline/corpus.ts#toScoringInputs` 的镜像，
//! 供 SGP 评分对拍与标注评测，子项目 3 的管线直接复用），以及整局点名名单 [`select_verdicts`]。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::baseline::{
    local_stats, lookup_stats, lookup_thresholds, percentile_band, z_score, MetricStats,
    ScoringData,
};
use super::death_attribution::{attribute_deaths, AttributedDeath};
use super::labels::{
    decide_label, decide_label_p3, mitigation_evidence, LabelInput, Mitigation, VerdictLabel,
};
use super::metrics::{
    end_metrics, timeline_metrics, EndMetricValues, EndStatsInput, Metric, TimelineMetricValues,
    END_METRICS, TIMELINE_METRICS,
};
use super::sub_scores::{
    combine_sub_scores, compute_sub_scores, weight_profile, Combined, SubScores,
};
use crate::lcu::api::timeline::SlimTimeline;
use crate::match_analysis::input::SgpSummary;
use crate::match_analysis::js::js_sort_order;
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::snapshot::{MatchSnapshot, SnapshotPlayer};
use crate::match_analysis::timeline::SnapshotTimeline;
use crate::match_analysis::timeline::{CardInput, RosterPlayer};
use crate::match_analysis::Fixes;

/// 单个玩家的打分输入（TS `PlayerScoringInput`）
///
/// - `position`: 分路（无分路模式任意值，内部按 `*` 处理）
/// - `timeline` / `deaths`: 无时间线时为 `None`；`deaths` 只含本人阵亡
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayerScoringInput {
    pub participant_id: i64,
    pub team_id: i64,
    pub win: bool,
    pub position: TeamPosition,
    pub champion_id: i64,
    pub end: EndMetricValues,
    pub timeline: Option<TimelineMetricValues>,
    pub deaths: Option<Vec<AttributedDeath>>,
}

/// 一局的打分上下文（TS `ScoringContext`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScoringContext {
    pub queue_id: i64,
    pub has_lanes: bool,
}

/// 单个玩家的打分结果（TS `PlayerScore`）
///
/// - `total`: 总分（单位：基准标准差）
/// - `band`: 在同队列 × 位置语料里的分档，如 `P60~P70`
/// - `contributions`: 参与加总的分项的有效贡献；未参与的为 `None`（TS 省略该键，`null` 与缺键等价）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayerScore {
    pub participant_id: i64,
    pub total: f64,
    pub band: String,
    pub sub: SubScores,
    pub contributions: SubScores,
    pub mitigation: Mitigation,
    pub label: VerdictLabel,
    pub deaths: Option<Vec<AttributedDeath>>,
}

/// TS `{ ...p.end, ...(p.timeline ?? {}) }[m] ?? null`：终局与时间线指标名不重叠
fn metric_value(p: &PlayerScoringInput, m: Metric) -> Option<f64> {
    if m.is_end() {
        p.end.get(m)
    } else {
        p.timeline.as_ref().and_then(|t| t.get(m))
    }
}

/// 给一局所有玩家打分（TS `scorePlayers`），全部修复打开；输出顺序与输入一致
pub fn score_players(
    players: &[PlayerScoringInput],
    ctx: ScoringContext,
    data: &ScoringData,
) -> Vec<PlayerScore> {
    score_players_with(players, ctx, data, Fixes::ALL)
}

/// 同 [`score_players`]，修复开关由调用方给（对拍 / 复测专用）；`fixes.p3_l1` 决定标签走 [`decide_label_p3`] 还是 TS 原判定
pub fn score_players_with(
    players: &[PlayerScoringInput],
    ctx: ScoringContext,
    data: &ScoringData,
    fixes: Fixes,
) -> Vec<PlayerScore> {
    // TS 的 localCache 按指标惰性计算；结果只依赖全体玩家该指标的值，这里预先算齐 22 个指标
    let local: HashMap<Metric, Option<MetricStats>> = END_METRICS
        .iter()
        .chain(TIMELINE_METRICS.iter())
        .map(|&m| {
            let values: Vec<Option<f64>> = players.iter().map(|p| metric_value(p, m)).collect();
            (m, local_stats(&values))
        })
        .collect();

    let first: Vec<(SubScores, Combined)> = players
        .iter()
        .map(|p| {
            let z = |m: Metric| -> Option<f64> {
                let stats = lookup_stats(
                    &data.baseline,
                    ctx.queue_id,
                    p.position,
                    p.champion_id,
                    ctx.has_lanes,
                    m,
                )
                .or_else(|| local.get(&m).copied().flatten());
                z_score(metric_value(p, m), stats)
            };
            let sub = compute_sub_scores(ctx.has_lanes, p.position, z);
            let combined = combine_sub_scores(&sub, weight_profile(p.position, ctx.has_lanes));
            (sub, combined)
        })
        .collect();

    players
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let (sub, combined) = first[i];
            let mates: Vec<Option<f64>> = players
                .iter()
                .enumerate()
                .filter(|(j, q)| q.team_id == p.team_id && *j != i)
                .map(|(j, _)| first[j].0.lane)
                .collect();
            let mitigation = mitigation_evidence(p.deaths.as_deref(), &mates);
            // 本队唯一最高：严格高于每名队友（并列不算）；无队友时不成立（否则空真值会判为最高）
            let has_mate = players
                .iter()
                .enumerate()
                .any(|(j, q)| j != i && q.team_id == p.team_id);
            let team_best = has_mate
                && players.iter().enumerate().all(|(j, q)| {
                    j == i || q.team_id != p.team_id || first[j].1.total < combined.total
                });
            // 本队唯一最低：犯罪的主责人；同理并列不算、无队友不成立
            let team_worst = has_mate
                && players.iter().enumerate().all(|(j, q)| {
                    j == i || q.team_id != p.team_id || first[j].1.total > combined.total
                });
            let has_timeline = p.timeline.is_some();
            let thresholds = lookup_thresholds(
                &data.thresholds,
                ctx.queue_id,
                p.position,
                ctx.has_lanes,
                has_timeline,
            );
            let li = LabelInput {
                win: p.win,
                total: combined.total,
                sub,
                thresholds,
                mitigated: mitigation.mitigated,
                has_timeline,
                team_best,
                team_worst,
            };
            let label = if fixes.p3_l1 {
                decide_label_p3(&li, p.timeline.and_then(|t| t.gold_diff14))
            } else {
                decide_label(&li)
            };
            PlayerScore {
                participant_id: p.participant_id,
                total: combined.total,
                band: percentile_band(combined.total, &thresholds.total),
                sub,
                contributions: combined.contributions,
                mitigation,
                label,
                deaths: p.deaths.clone(),
            }
        })
        .collect()
}

/// 快照 → 打分输入（TS `scoreSnapshot` 的输入构造）：终局指标从快照玩家行算（参团率分母为本队击杀和，
/// 视野 / 资源伤害 / 控制时长缺失为 `None`），时间线部分取时间线段预先算好的 `metrics` / `deaths`；顺序同 `snapshot.players`
pub fn snapshot_scoring_inputs(
    snapshot: &MatchSnapshot,
    timeline: Option<&SnapshotTimeline>,
) -> Vec<PlayerScoringInput> {
    let mut team_kills: HashMap<i64, i64> = HashMap::new();
    for p in &snapshot.players {
        *team_kills.entry(p.team_id).or_insert(0) += p.kills;
    }
    snapshot
        .players
        .iter()
        .map(|p| PlayerScoringInput {
            participant_id: p.participant_id,
            team_id: p.team_id,
            win: p.win,
            position: p.team_position,
            champion_id: p.champion_id,
            end: end_metrics(&EndStatsInput {
                duration_sec: snapshot.duration_seconds as f64,
                kills: p.kills as f64,
                deaths: p.deaths as f64,
                assists: p.assists as f64,
                team_kills: team_kills.get(&p.team_id).copied().unwrap_or(0) as f64,
                damage_to_champions: p.damage as f64,
                gold: p.gold as f64,
                cs: p.cs as f64,
                vision_score: p.ward_score.map(|v| v as f64),
                objective_damage: p.objective_damage.map(|v| v as f64),
                cc_seconds: p.cc_seconds.map(|v| v as f64),
            }),
            timeline: timeline.and_then(|t| t.metrics.get(&p.participant_id).copied()),
            deaths: timeline.map(|t| {
                t.deaths
                    .iter()
                    .filter(|d| d.victim_id == p.participant_id)
                    .cloned()
                    .collect()
            }),
        })
        .collect()
}

/// 给快照里每位玩家打分（TS `scoreSnapshot`），全部修复打开；`timeline` 为 [`build_snapshot_timeline`](crate::match_analysis::timeline::build_snapshot_timeline) 的结果，
/// 返回顺序同 `snapshot.players`
pub fn score_snapshot(
    snapshot: &MatchSnapshot,
    timeline: Option<&SnapshotTimeline>,
    data: &ScoringData,
) -> Vec<PlayerScore> {
    score_snapshot_with(snapshot, timeline, data, Fixes::ALL)
}

/// 同 [`score_snapshot`]，修复开关由调用方给（对拍 / 复测专用）
pub fn score_snapshot_with(
    snapshot: &MatchSnapshot,
    timeline: Option<&SnapshotTimeline>,
    data: &ScoringData,
    fixes: Fixes,
) -> Vec<PlayerScore> {
    score_players_with(
        &snapshot_scoring_inputs(snapshot, timeline),
        ScoringContext {
            queue_id: snapshot.queue_id,
            has_lanes: snapshot.mode_context.has_lanes,
        },
        data,
        fixes,
    )
}

/// 有分路的队列（TS `scripts/baseline/corpus.ts` 的 `LANED_QUEUES`）
pub const LANED_QUEUES: [i64; 2] = [420, 440];

/// SGP SUMMARY 的打分输入与中间量（`deaths` / `metrics` 供 SGP 评分对拍单独比对）
#[derive(Debug, Clone, PartialEq)]
pub struct SummaryScoring {
    pub inputs: Vec<PlayerScoringInput>,
    pub deaths: Option<Vec<AttributedDeath>>,
    pub metrics: Option<BTreeMap<i64, TimelineMetricValues>>,
}

/// SGP SUMMARY（可选带同源 DETAILS 裁剪时间线）→ 打分输入（TS `scripts/baseline/corpus.ts#toScoringInputs` 的镜像）。
///
/// 口径与 app 的快照路径不同（见规格待办 (b)）：分路直接取 SUMMARY 的 `teamPosition`（不推断，空串 / 非法值按未知），
/// 无分路队列一律未知；地图有分路 11、否则 12；名册名字为空、英雄名为 id 字符串；有 `slim` 就算阵亡归责与时间线指标
/// （不看卡片是否为空）；SUMMARY 与 DETAILS 同源，participantId 一致，不 remap
pub fn scoring_inputs_from_summary(g: &SgpSummary, slim: Option<&SlimTimeline>) -> SummaryScoring {
    let has_lanes = LANED_QUEUES.contains(&g.queue_id);
    let position_of = |tp: &Option<String>| -> TeamPosition {
        if has_lanes {
            tp.as_deref()
                .and_then(TeamPosition::parse_lane)
                .unwrap_or(TeamPosition::Unknown)
        } else {
            TeamPosition::Unknown
        }
    };
    let mut team_kills: HashMap<i64, i64> = HashMap::new();
    for p in &g.participants {
        *team_kills.entry(p.team_id).or_insert(0) += p.kills;
    }
    let roster: Vec<RosterPlayer> = g
        .participants
        .iter()
        .map(|p| RosterPlayer {
            participant_id: p.participant_id,
            team_id: p.team_id,
            team_position: position_of(&p.team_position),
            champion: p.champion_id.to_string(),
            name: String::new(),
        })
        .collect();
    let card_input = slim.map(|tl| CardInput {
        tl: tl.clone(),
        roster,
        has_lanes,
        has_item_build: true,
        map_id: if has_lanes { 11 } else { 12 },
        // 只有卡片层读开关（P2-F2 死亡卡文本），这里只算阵亡归责与指标，不受影响
        fixes: Fixes::ALL,
    });
    let deaths = card_input.as_ref().map(attribute_deaths);
    let metrics = match (&card_input, &deaths) {
        (Some(ci), Some(d)) => Some(timeline_metrics(ci, d, g.game_duration)),
        _ => None,
    };
    let inputs = g
        .participants
        .iter()
        .map(|p| PlayerScoringInput {
            participant_id: p.participant_id,
            team_id: p.team_id,
            win: p.win,
            position: position_of(&p.team_position),
            champion_id: p.champion_id,
            end: end_metrics(&EndStatsInput {
                duration_sec: g.game_duration as f64,
                kills: p.kills as f64,
                deaths: p.deaths as f64,
                assists: p.assists as f64,
                team_kills: team_kills.get(&p.team_id).copied().unwrap_or(0) as f64,
                damage_to_champions: p.total_damage_dealt_to_champions as f64,
                gold: p.gold_earned as f64,
                cs: (p.total_minions_killed + p.neutral_minions_killed) as f64,
                vision_score: p.vision_score.map(|v| v as f64),
                objective_damage: p.damage_dealt_to_objectives.map(|v| v as f64),
                cc_seconds: p.time_c_cing_others.map(|v| v as f64),
            }),
            timeline: metrics
                .as_ref()
                .and_then(|m| m.get(&p.participant_id).copied()),
            deaths: deaths.as_ref().map(|d| {
                d.iter()
                    .filter(|x| x.victim_id == p.participant_id)
                    .cloned()
                    .collect()
            }),
        })
        .collect();
    SummaryScoring {
        inputs,
        deaths,
        metrics,
    }
}

/// 选人需要的玩家字段（TS `VerdictCandidate`，快照玩家行的子集；TS 的可选数值缺省按 0）
#[derive(Debug, Clone, PartialEq)]
pub struct VerdictCandidate {
    pub participant_id: i64,
    pub team_id: i64,
    pub is_me: bool,
    pub kills: f64,
    pub deaths: f64,
    pub kda: f64,
}

impl From<&SnapshotPlayer> for VerdictCandidate {
    fn from(p: &SnapshotPlayer) -> Self {
        VerdictCandidate {
            participant_id: p.participant_id,
            team_id: p.team_id,
            is_me: p.is_me,
            kills: p.kills as f64,
            deaths: p.deaths as f64,
            kda: p.kda,
        }
    }
}

/// 点名名单的一项（TS `PlayerScore & { mustInclude }`），JSON 拍平
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    #[serde(flatten)]
    pub score: PlayerScore,
    pub must_include: bool,
}

/// 点名上限（TS `MAX_VERDICTS`）
pub const MAX_VERDICTS: usize = 7;
/// 点名下限（TS `MIN_VERDICTS`）
pub const MIN_VERDICTS: usize = 4;

/// TS `num`：有限数原样，其余按 0
fn num(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// 每队按击杀 / 死亡取第一（TS `teamTop`）：死亡并列取 KDA 低者、击杀并列取 KDA 高者，再按 participantId
fn team_top<'a>(team: &[&'a VerdictCandidate], by_deaths: bool) -> Option<&'a VerdictCandidate> {
    let mut sorted = team.to_vec();
    sorted.sort_by(|a, b| {
        let (ka, kb) = if by_deaths {
            (a.deaths, b.deaths)
        } else {
            (a.kills, b.kills)
        };
        let k = if by_deaths {
            num(a.kda) - num(b.kda)
        } else {
            num(b.kda) - num(a.kda)
        };
        js_sort_order(num(kb) - num(ka))
            .then_with(|| js_sort_order(k))
            .then_with(|| a.participant_id.cmp(&b.participant_id))
    });
    sorted.first().copied()
}

/// 选出整局点名名单（TS `selectVerdicts`）：必出 = 本人、各队击杀 / 死亡第一、所有非正常；
/// 4-7 条（总人数不足 4 时全员），按影响力降序；影响力 = |总分| + 非正常 10
pub fn select_verdicts(players: &[VerdictCandidate], scores: &[PlayerScore]) -> Vec<Verdict> {
    struct Row<'a> {
        s: &'a PlayerScore,
        is_me: bool,
        core: bool,
        must: bool,
        impact: f64,
    }
    fn by_impact(a: &Row<'_>, b: &Row<'_>) -> std::cmp::Ordering {
        js_sort_order(b.impact - a.impact).then_with(|| a.s.participant_id.cmp(&b.s.participant_id))
    }
    fn tier(v: &Row<'_>) -> u8 {
        if v.is_me {
            0
        } else if v.core {
            1
        } else if v.must {
            2
        } else {
            3
        }
    }

    // TS `Map<teamId, VerdictCandidate[]>`（只用于取每队第一，迭代顺序不影响结果）
    let mut teams: Vec<(i64, Vec<&VerdictCandidate>)> = Vec::new();
    for p in players {
        match teams.iter_mut().find(|(t, _)| *t == p.team_id) {
            Some((_, list)) => list.push(p),
            None => teams.push((p.team_id, vec![p])),
        }
    }
    let mut core: HashSet<i64> = players
        .iter()
        .filter(|p| p.is_me)
        .map(|p| p.participant_id)
        .collect();
    for (_, team) in &teams {
        if let Some(k) = team_top(team, false) {
            core.insert(k.participant_id);
        }
        if let Some(d) = team_top(team, true) {
            core.insert(d.participant_id);
        }
    }
    // TS `new Map(scores.map(...))`：participantId 重复时后者覆盖
    let by_id: HashMap<i64, &PlayerScore> = scores.iter().map(|s| (s.participant_id, s)).collect();
    let all: Vec<Row<'_>> = players
        .iter()
        .filter_map(|p| {
            let s = *by_id.get(&p.participant_id)?;
            let is_core = core.contains(&p.participant_id);
            let normal = s.label == VerdictLabel::Normal;
            Some(Row {
                s,
                is_me: p.is_me,
                core: is_core,
                must: is_core || !normal,
                impact: s.total.abs() + if normal { 0.0 } else { 10.0 },
            })
        })
        .collect();
    let mut ordered: Vec<&Row<'_>> = all.iter().collect();
    ordered.sort_by(|a, b| tier(a).cmp(&tier(b)).then_with(|| by_impact(a, b)));
    let wanted = all.iter().filter(|v| v.must).count();
    let take = ordered
        .len()
        .min(MAX_VERDICTS)
        .min(wanted.max(MIN_VERDICTS));
    let mut chosen: Vec<&Row<'_>> = ordered.into_iter().take(take).collect();
    chosen.sort_by(|a, b| by_impact(a, b));
    chosen
        .into_iter()
        .map(|v| Verdict {
            score: v.s.clone(),
            must_include: v.must,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::input::{from_lcu, LcuGame, NameTable};
    use crate::match_analysis::scoring::death_attribution::blame_of;
    use crate::match_analysis::scoring::death_attribution::DeathKind;
    use crate::match_analysis::scoring::test_helpers::{
        assert_close, unit_scoring_data, zero_end_metrics, zero_timeline_metrics,
    };
    use crate::match_analysis::snapshot::build_snapshot;
    use crate::match_analysis::test_support::make_scoring_timeline;
    use crate::match_analysis::test_support::{make_scoring_game, regression_fixture};
    use crate::match_analysis::timeline::{build_snapshot_timeline, SnapshotTimeline};
    use serde_json::json;

    const POS: [TeamPosition; 5] = [
        TeamPosition::Top,
        TeamPosition::Jungle,
        TeamPosition::Middle,
        TeamPosition::Bottom,
        TeamPosition::Utility,
    ];
    const CTX: ScoringContext = ScoringContext {
        queue_id: 420,
        has_lanes: true,
    };

    // ═════ scorePlayers.spec.ts ═════
    /// TS `player(pid)`：1-5 蓝方（败）、6-10 红方（胜），全部指标 0、无阵亡
    fn player(pid: i64) -> PlayerScoringInput {
        PlayerScoringInput {
            participant_id: pid,
            team_id: if pid <= 5 { 100 } else { 200 },
            win: pid > 5,
            position: POS[((pid - 1) % 5) as usize],
            champion_id: pid,
            end: zero_end_metrics(),
            timeline: Some(zero_timeline_metrics()),
            deaths: Some(vec![]),
        }
    }

    /// TS `game({})`：10 人默认局，用例按下标改字段
    fn game() -> Vec<PlayerScoringInput> {
        (1..=10).map(player).collect()
    }

    fn death(victim_id: i64, minute: i64, kind: DeathKind, r: f64) -> AttributedDeath {
        AttributedDeath {
            victim_id,
            timestamp: minute * 60000,
            kind,
            responsibility: r,
            enemies: 1,
            allies: 1,
            absent_partner: None,
            consequence: 1.0,
            traded: None,
        }
    }

    /// TS 用例里的「单线被单杀 3 次」上单时间线：三差 −1、死亡成本 2、对线期阵亡责任 3
    fn solo_killed_top(players: &mut [PlayerScoringInput]) {
        players[0].timeline = Some(TimelineMetricValues {
            gold_diff14: Some(-1.0),
            xp_diff14: Some(-1.0),
            cs_diff14: Some(-1.0),
            death_cost_per_min: Some(2.0),
            lane_death_responsibility: Some(3.0),
            ..zero_timeline_metrics()
        });
        players[0].deaths = Some(vec![
            death(1, 4, DeathKind::Solo, 1.0),
            death(1, 7, DeathKind::Solo, 1.0),
            death(1, 10, DeathKind::Solo, 1.0),
        ]);
    }

    /// TS `collapsedLane`：三差 −2
    fn collapsed_lane() -> Option<TimelineMetricValues> {
        Some(TimelineMetricValues {
            gold_diff14: Some(-2.0),
            xp_diff14: Some(-2.0),
            cs_diff14: Some(-2.0),
            ..zero_timeline_metrics()
        })
    }

    /// TS `carry`：参团率 / 经济转化 / 经济 / 补刀 / 资源伤害 / 野怪参与全为 1
    fn carry(deaths: Vec<AttributedDeath>) -> impl FnOnce(&mut PlayerScoringInput) {
        move |p| {
            p.end = EndMetricValues {
                kill_participation: Some(1.0),
                damage_per_gold: Some(1.0),
                gpm: Some(1.0),
                csm: Some(1.0),
                objective_damage_per_min: Some(1.0),
                ..zero_end_metrics()
            };
            p.timeline = Some(TimelineMetricValues {
                objective_participation: Some(1.0),
                ..zero_timeline_metrics()
            });
            p.deaths = Some(deaths);
        }
    }

    #[test]
    fn should_label_single_lane_solo_killed_top_as_crime_without_mitigation() {
        let mut players = game();
        solo_killed_top(&mut players);
        let s = &score_players(&players, CTX, &unit_scoring_data())[0];
        // 对线 = mean(−1,−1,−1) + 0.5×(−z(3)) = −2.5；死亡质量 = −2
        assert_close(s.sub.lane.unwrap(), -2.5, 2);
        assert_close(s.sub.death_quality.unwrap(), -2.0, 2);
        // 总分 = 0.3×(−2.5) + 0.25×(−2) = −1.25
        assert_close(s.total, -1.25, 2);
        assert_eq!(s.band, "低于 P10");
        assert!(!s.mitigation.mitigated);
        assert_eq!(s.label.as_str(), "犯罪");
    }

    #[test]
    fn should_not_penalize_lane_when_lane_deaths_match_baseline() {
        let mut players = game();
        players[0].timeline = Some(TimelineMetricValues {
            gold_diff14: Some(-1.0),
            xp_diff14: Some(-1.0),
            cs_diff14: Some(-1.0),
            ..zero_timeline_metrics()
        });
        players[0].deaths = Some(vec![death(1, 5, DeathKind::Solo, 1.0)]);
        assert_close(
            score_players(&players, CTX, &unit_scoring_data())[0]
                .sub
                .lane
                .unwrap(),
            -1.0,
            2,
        );
    }

    #[test]
    fn should_label_losing_carry_as_dragged_with_mitigation_reasons() {
        let mut players = game();
        players[0].timeline = collapsed_lane();
        players[1].timeline = collapsed_lane();
        carry(vec![
            death(4, 20, DeathKind::Ganked, 0.5),
            death(4, 25, DeathKind::Collapse, 0.3),
        ])(&mut players[3]);
        let s = &score_players(&players, CTX, &unit_scoring_data())[3];
        // 下路：0.2×0 + 0.35×0.5 + 0.2×0 + 0.15×1 + 0.1×1 = 0.425
        assert_close(s.total, 0.425, 2);
        assert_eq!(
            s.mitigation.reasons,
            vec!["阵亡 2 次中 2 次是被抓或队友先倒下", "2 名队友对线明显落后"]
        );
        // P3-L1：被连累改名甩锅（TS 原值「被连累」）
        assert_eq!(s.label.as_str(), "甩锅");
    }

    #[test]
    fn should_label_losing_carry_as_dragged_without_evidence() {
        let mut players = game();
        carry(vec![
            death(4, 20, DeathKind::Solo, 1.0),
            death(4, 25, DeathKind::Solo, 1.0),
        ])(&mut players[3]);
        let s = &score_players(&players, CTX, &unit_scoring_data())[3];
        assert_close(s.total, 0.425, 2);
        // P3-L1：被连累改名甩锅（TS 原值「被连累」）
        assert!(!s.mitigation.mitigated);
        assert_eq!(s.label.as_str(), "甩锅");
    }

    #[test]
    fn should_label_outclassed_when_two_teammates_lost_lane() {
        let mut players = game();
        solo_killed_top(&mut players);
        players[1].timeline = collapsed_lane();
        players[2].timeline = collapsed_lane();
        let s = &score_players(&players, CTX, &unit_scoring_data())[0];
        assert_close(s.total, -1.25, 2);
        assert_eq!(s.mitigation.reasons, vec!["2 名队友对线明显落后"]);
        assert_eq!(s.label.as_str(), "被爆");
    }

    #[test]
    fn should_label_lone_best_loser_between_p40_and_p60_as_dragged() {
        let mut players = game();
        players[2].end = EndMetricValues {
            gpm: Some(0.4),
            csm: Some(0.4),
            ..zero_end_metrics()
        };
        players[3].end = EndMetricValues {
            gpm: Some(0.5),
            csm: Some(0.5),
            ..zero_end_metrics()
        };
        let out = score_players(&players, CTX, &unit_scoring_data());
        // 下路：发育 0.5 × 0.15 = 0.075（P40 = −0.1 以上、P60 = 0.15 以下）；中单：0.4 × 0.15 = 0.06
        assert_close(out[3].total, 0.075, 2);
        // P3-L1：被连累改名甩锅；中单 0.06 ≥ P50(0)，败方尽力（TS 原值「被连累」「正常」）
        assert_eq!(out[3].label.as_str(), "甩锅");
        assert_close(out[2].total, 0.06, 2);
        assert_eq!(out[2].label.as_str(), "尽力");
    }

    #[test]
    fn should_fall_back_to_local_stats_without_baseline_queue() {
        let out = score_players(
            &game(),
            ScoringContext {
                queue_id: 9999,
                has_lanes: true,
            },
            &unit_scoring_data(),
        );
        for s in &out {
            assert!(s.total.is_finite());
            // P3-L1：全员 0 分 ≥ P50(0)，败方（1-5）为尽力（TS 原值全是「正常」）
            assert_eq!(
                s.label.as_str(),
                if s.participant_id <= 5 {
                    "尽力"
                } else {
                    "正常"
                }
            );
        }
    }

    #[test]
    fn should_keep_input_order_and_be_deterministic() {
        let mut players = game();
        players[2].end = EndMetricValues {
            gpm: Some(2.0),
            ..zero_end_metrics()
        };
        let a = score_players(&players, CTX, &unit_scoring_data());
        assert_eq!(
            a.iter().map(|s| s.participant_id).collect::<Vec<_>>(),
            (1..=10).collect::<Vec<i64>>()
        );
        assert_eq!(score_players(&players, CTX, &unit_scoring_data()), a);
    }

    #[test]
    fn should_not_label_tied_best_losers_as_dragged() {
        let mut players = game();
        for i in [2, 3] {
            players[i].position = TeamPosition::Bottom;
            players[i].end = EndMetricValues {
                gpm: Some(0.5),
                csm: Some(0.5),
                ..zero_end_metrics()
            };
        }
        let out = score_players(&players, CTX, &unit_scoring_data());
        // 同位置同数值：总分 0.5 × 0.15 = 0.075，落在 P40(−0.1)~P70(0.3) 之间
        assert_close(out[2].total, 0.075, 2);
        assert_close(out[3].total, 0.075, 2);
        // P3-L1：0.075 ≥ P50(0)，败方尽力；仍不是甩锅（并列不算唯一最高）（TS 原值「正常」）
        assert_eq!(out[2].label.as_str(), "尽力");
        assert_eq!(out[3].label.as_str(), "尽力");
    }

    #[test]
    fn should_not_treat_lone_player_as_team_best() {
        // 1 号独自一队（100），其余为 200；1 号败方总分 0 ∈ [P40, P70)
        let mut players = game();
        for (i, p) in players.iter_mut().enumerate() {
            p.team_id = if i == 0 { 100 } else { 200 };
        }
        let s = &score_players(&players, CTX, &unit_scoring_data())[0];
        assert_close(s.total, 0.0, 2);
        // P3-L1：总分 0 ≥ P50(0)，败方尽力；仍不是甩锅（TS 原值「正常」）
        assert_eq!(s.label.as_str(), "尽力");
    }

    // ═════ match.spec.ts：selectVerdicts ═════
    /// TS `score(pid, label, total)`
    fn score(participant_id: i64, label: VerdictLabel, total: f64) -> PlayerScore {
        PlayerScore {
            participant_id,
            total,
            band: String::new(),
            sub: SubScores::default(),
            contributions: SubScores::default(),
            mitigation: Mitigation::default(),
            label,
            deaths: None,
        }
    }

    const KILLS: [f64; 10] = [10.0, 2.0, 3.0, 1.0, 0.0, 9.0, 4.0, 2.0, 1.0, 0.0];
    const DEATHS: [f64; 10] = [1.0, 2.0, 3.0, 4.0, 9.0, 1.0, 2.0, 8.0, 3.0, 4.0];

    /// TS `cand(isMe)`
    fn cand(is_me: i64) -> Vec<VerdictCandidate> {
        (0..10)
            .map(|i| VerdictCandidate {
                participant_id: i as i64 + 1,
                team_id: if i < 5 { 100 } else { 200 },
                is_me: i as i64 + 1 == is_me,
                kills: KILLS[i],
                deaths: DEATHS[i],
                kda: 2.0,
            })
            .collect()
    }

    fn ids(v: &[Verdict]) -> Vec<i64> {
        v.iter().map(|x| x.score.participant_id).collect()
    }

    #[test]
    fn should_select_me_team_leaders_and_non_normal_by_impact() {
        use VerdictLabel::{Crime, Dragged, Normal};
        let totals = [0.5, 0.1, 0.6, 0.0, -0.4, 0.9, -1.3, -0.2, 0.0, 0.0];
        let labels = [
            Normal, Normal, Dragged, Normal, Normal, Normal, Crime, Normal, Normal, Normal,
        ];
        let scores: Vec<PlayerScore> = (0..10)
            .map(|i| score(i as i64 + 1, labels[i], totals[i]))
            .collect();
        let out = select_verdicts(&cand(2), &scores);
        assert_eq!(ids(&out), vec![7, 3, 6, 1, 5, 8, 2]);
        assert!(out.iter().all(|v| v.must_include));
    }

    #[test]
    fn should_cap_at_seven_and_keep_me() {
        let scores: Vec<PlayerScore> = (0..10)
            .map(|i| {
                score(
                    i + 1,
                    VerdictLabel::Crime,
                    if i == 9 { 0.0 } else { (i + 1) as f64 },
                )
            })
            .collect();
        let out = select_verdicts(&cand(10), &scores);
        assert_eq!(out.len(), 7);
        assert!(ids(&out).contains(&10));
    }

    #[test]
    fn should_pad_to_four_with_normal_and_take_all_when_fewer() {
        let scores: Vec<PlayerScore> = (1..=10)
            .map(|id| score(id, VerdictLabel::Normal, 0.0))
            .collect();
        let mut got = ids(&select_verdicts(&cand(1), &scores));
        got.sort();
        assert_eq!(got, vec![1, 5, 6, 8]);
        let three: Vec<PlayerScore> = (1..=3)
            .map(|id| score(id, VerdictLabel::Normal, 0.0))
            .collect();
        assert_eq!(select_verdicts(&cand(1)[..3], &three).len(), 3);
    }

    // ═════ Rust 新增：toScoringInputs 镜像 ═════
    /// 10 人 SUMMARY（同 `makeScoringGame` 的终局数值）；`queue` 决定是否有分路，pid 3 的分路为空串
    fn summary(queue: i64) -> SgpSummary {
        let participants: Vec<serde_json::Value> = (1..=10_i64)
            .map(|id| {
                let pos = ["TOP", "JUNGLE", "MIDDLE", "BOTTOM", "UTILITY"][((id - 1) % 5) as usize];
                json!({
                    "participantId": id,
                    "teamId": if id <= 5 { 100 } else { 200 },
                    "championId": id,
                    "win": id <= 5,
                    "kills": id,
                    "deaths": 11 - id,
                    "assists": 5,
                    "totalDamageDealtToChampions": 10000 + id * 1000,
                    "goldEarned": 9000 + id * 300,
                    "totalMinionsKilled": 150,
                    "neutralMinionsKilled": 5,
                    "visionScore": 20,
                    "damageDealtToObjectives": id * 1000,
                    "timeCCingOthers": id * 2,
                    "teamPosition": if id == 3 { "" } else { pos },
                })
            })
            .collect();
        serde_json::from_value(json!({
            "gameId": 7,
            "platformId": "TEST",
            "queueId": queue,
            "gameDuration": 1800,
            "participants": participants,
        }))
        .expect("构造的 SUMMARY 可解析")
    }

    #[test]
    fn should_mirror_to_scoring_inputs_for_summary_with_timeline() {
        let s = scoring_inputs_from_summary(&summary(420), Some(&make_scoring_timeline()));
        assert_eq!(s.inputs.len(), 10);
        assert_eq!(s.inputs[0].position, TeamPosition::Top);
        // 分路空串不推断（TS `p.teamPosition ?? ''`），按未知处理
        assert_eq!(s.inputs[2].position, TeamPosition::Unknown);
        let deaths = s.deaths.as_ref().expect("有时间线就有阵亡归责");
        assert_eq!(deaths.len(), 1);
        assert_eq!((deaths[0].victim_id, deaths[0].kind), (6, DeathKind::Solo));
        assert_eq!(s.inputs[5].deaths.as_deref(), Some(&deaths[..]));
        assert_eq!(s.inputs[0].deaths, Some(vec![]));
        let metrics = s.metrics.as_ref().expect("有时间线就有时间线指标");
        assert_eq!(metrics.len(), 10);
        assert_eq!(s.inputs[0].timeline, Some(metrics[&1]));
        // 参团率分母 = 本队击杀和（1+2+3+4+5 = 15）
        assert_close(s.inputs[0].end.kill_participation.unwrap(), 6.0 / 15.0, 6);
        assert_close(s.inputs[0].end.vision_per_min.unwrap(), 20.0 / 30.0, 6);
    }

    #[test]
    fn should_score_summary_without_timeline_and_without_lanes() {
        let s = scoring_inputs_from_summary(&summary(450), None);
        assert!(s.deaths.is_none() && s.metrics.is_none());
        assert!(s.inputs.iter().all(|p| p.position == TeamPosition::Unknown));
        assert!(s
            .inputs
            .iter()
            .all(|p| p.timeline.is_none() && p.deaths.is_none()));
        let scores = score_players(
            &s.inputs,
            ScoringContext {
                queue_id: 450,
                has_lanes: false,
            },
            &ScoringData::default(),
        );
        assert_eq!(scores.len(), 10);
        assert!(scores
            .iter()
            .all(|x| x.sub.lane.is_none() && x.deaths.is_none()));
    }

    // ═════ match.spec.ts：scoreSnapshot ═════
    fn scoring_game() -> LcuGame {
        serde_json::from_value(make_scoring_game()).expect("构造对局可解析为 LcuGame")
    }

    #[test]
    fn should_score_every_player_in_snapshot_order_without_timeline() {
        let input = from_lcu(&scoring_game(), None, &NameTable::default(), None);
        let snap = build_snapshot(&input);
        let scores = score_snapshot(&snap, None, &ScoringData::default());
        assert_eq!(
            scores.iter().map(|s| s.participant_id).collect::<Vec<_>>(),
            snap.players
                .iter()
                .map(|p| p.participant_id)
                .collect::<Vec<_>>()
        );
        assert!(scores.iter().all(|s| s.deaths.is_none()));
    }

    #[test]
    fn should_take_victim_deaths_from_snapshot_attribution() {
        // TS 把未 remap 的时间线直接交给 buildMatchSnapshot（participants 为空、pid 已是 LCU 口径）；
        // Rust 的 from_lcu 会按 puuid remap（空映射会把 pid 全清成 0），所以绕过 remap、直接放进 MatchInput
        let mut input = from_lcu(&scoring_game(), None, &NameTable::default(), None);
        input.timeline = Some(make_scoring_timeline());
        let snap = build_snapshot(&input);
        let tl = build_snapshot_timeline(&input, &snap).expect("有死亡卡");
        let s6 = score_snapshot(&snap, Some(&tl), &ScoringData::default())
            .into_iter()
            .find(|s| s.participant_id == 6)
            .unwrap();
        let kinds: Vec<DeathKind> = s6.deaths.unwrap().iter().map(|d| d.kind).collect();
        assert_eq!(kinds, vec![DeathKind::Solo]);
    }

    // ═════ regression.spec.ts（入库匿名回归局 + R₀ 基准数据 PARITY_SCORING_DATA） ═════
    const NEGATIVE: [VerdictLabel; 3] = [
        VerdictLabel::Crime,
        VerdictLabel::Stomped,
        VerdictLabel::Tethered,
    ];

    /// TS `snapOf(fx, withTimeline)`：remap 后组快照与时间线段；本人取战绩查询对象（同 parity）
    fn snap_of(which: char, with_timeline: bool) -> (MatchSnapshot, Option<SnapshotTimeline>) {
        let (game, slim) = regression_fixture(which);
        let input = from_lcu(
            &game,
            with_timeline.then_some(&slim),
            &NameTable::default(),
            game.queried_puuid(),
        );
        let snap = build_snapshot(&input);
        let tl = build_snapshot_timeline(&input, &snap);
        (snap, tl)
    }

    fn scores_of(snap: &(MatchSnapshot, Option<SnapshotTimeline>)) -> Vec<PlayerScore> {
        score_snapshot(
            &snap.0,
            snap.1.as_ref(),
            &crate::match_analysis::parity::PARITY_SCORING_DATA,
        )
    }

    fn label_of(snap: &(MatchSnapshot, Option<SnapshotTimeline>), pid: i64) -> VerdictLabel {
        scores_of(snap)
            .into_iter()
            .find(|s| s.participant_id == pid)
            .unwrap()
            .label
    }

    fn candidates(snap: &MatchSnapshot) -> Vec<VerdictCandidate> {
        snap.players.iter().map(VerdictCandidate::from).collect()
    }

    #[test]
    fn should_not_label_losing_carry_of_a_as_crime_or_outclassed() {
        let l = label_of(&snap_of('a', true), 4);
        assert!(
            ![VerdictLabel::Crime, VerdictLabel::Stomped].contains(&l),
            "{l:?}"
        );
    }

    #[test]
    fn should_name_and_negatively_label_player_1_of_a() {
        let snap = snap_of('a', true);
        let chosen = select_verdicts(&candidates(&snap.0), &scores_of(&snap));
        let v = chosen
            .iter()
            .find(|x| x.score.participant_id == 1)
            .expect("pid 1 应被点名");
        assert!(NEGATIVE.contains(&v.score.label), "{:?}", v.score.label);
    }

    #[test]
    fn should_not_label_carry_of_a_as_crime_without_timeline() {
        assert_ne!(label_of(&snap_of('a', false), 4), VerdictLabel::Crime);
    }

    #[test]
    fn should_not_label_losing_carry_of_b_as_crime_or_outclassed() {
        let l = label_of(&snap_of('b', true), 9);
        assert!(
            ![VerdictLabel::Crime, VerdictLabel::Stomped].contains(&l),
            "{l:?}"
        );
    }

    #[test]
    fn should_label_constructed_solo_killed_top_negatively_without_mitigation() {
        let mut players = game();
        players[0].timeline = Some(TimelineMetricValues {
            gold_diff14: Some(-1.0),
            xp_diff14: Some(-1.0),
            cs_diff14: Some(-1.0),
            death_cost_per_min: Some(2.0),
            ..zero_timeline_metrics()
        });
        players[0].deaths = Some(vec![
            death(1, 4, DeathKind::Solo, 1.0),
            death(1, 7, DeathKind::Solo, 1.0),
            death(1, 10, DeathKind::Solo, 1.0),
        ]);
        let s = &score_players(&players, CTX, &unit_scoring_data())[0];
        assert!(NEGATIVE.contains(&s.label), "{:?}", s.label);
        assert!(!s.mitigation.mitigated);
        assert!(s.mitigation.reasons.is_empty());
    }

    /// TS 的确定性用例另断言 `buildScoredAttribution`（`matchDetail/`，不在子项目 1），此处不移植该断言
    #[test]
    fn should_be_deterministic_across_runs() {
        for which in ['a', 'b'] {
            let (s1, s2) = (snap_of(which, true), snap_of(which, true));
            let (r1, r2) = (scores_of(&s1), scores_of(&s2));
            assert_eq!(r1, r2);
            assert_eq!(
                r1.iter().map(|s| s.label).collect::<Vec<_>>(),
                r2.iter().map(|s| s.label).collect::<Vec<_>>()
            );
            assert_eq!(
                select_verdicts(&candidates(&s1.0), &r1),
                select_verdicts(&candidates(&s2.0), &r2)
            );
        }
    }

    /// TS `it.each` 的公共断言：每次阵亡全场分到的责任 = 死者 + 搭档分担，且不超过该类型的满额系数
    fn assert_blame_closure(which: char) {
        let (snap, tl) = snap_of(which, true);
        let deaths = tl.expect("回归局有时间线").deaths;
        assert!(!deaths.is_empty());
        let pids: Vec<i64> = snap.players.iter().map(|p| p.participant_id).collect();
        for d in &deaths {
            let total = pids.iter().fold(0.0, |s, pid| s + blame_of(d, *pid));
            let shared = d.responsibility + d.absent_partner.map_or(0.0, |a| a.share);
            assert_close(total, shared, 6);
            assert!(total <= d.kind.responsibility() + 1e-9, "{d:?}");
        }
    }

    #[test]
    fn should_conserve_blame_in_regression_a() {
        assert_blame_closure('a');
    }

    #[test]
    fn should_conserve_blame_in_regression_b() {
        assert_blame_closure('b');
    }

    /// 修复开关：`score_players` = 全开；`Fixes::NONE` 得到 TS 原判定
    #[test]
    fn should_apply_p3_l1_only_when_fix_enabled() {
        let mut players = game();
        carry(vec![death(4, 20, DeathKind::Solo, 1.0)])(&mut players[3]);
        let data = unit_scoring_data();
        let pure = score_players_with(&players, CTX, &data, crate::match_analysis::Fixes::NONE);
        let all = score_players(&players, CTX, &data);
        assert_eq!(pure[3].label.as_str(), "被连累");
        assert_eq!(all[3].label.as_str(), "甩锅");
        // 只改标签：总分、分项、证据逐字段相同
        for (a, b) in pure.iter().zip(&all) {
            assert_eq!(
                (a.total, a.sub, &a.mitigation),
                (b.total, b.sub, &b.mitigation)
            );
        }
    }

    /// 无分路（`has_lanes: false`）时即使有正的 gold_diff14 也不出碾压（对线分项为空）
    #[test]
    fn should_not_dominate_without_lanes_even_with_positive_gold_diff() {
        let mut players = game();
        for p in players.iter_mut().filter(|p| p.win) {
            p.timeline = Some(TimelineMetricValues {
                gold_diff14: Some(5000.0),
                ..zero_timeline_metrics()
            });
        }
        let ctx = ScoringContext {
            queue_id: 420,
            has_lanes: false,
        };
        let out = score_players_with(&players, ctx, &unit_scoring_data(), Fixes::ALL);
        for s in &out {
            assert_eq!(s.sub.lane, None);
            assert_ne!(s.label, VerdictLabel::Dominant);
        }
    }
}
