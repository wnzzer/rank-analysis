//! # 归因骨架（TS `matchDetail/scoredAttribution.ts` + `types.ts`）
//!
//! 评分 → 标签 → 必出名单 → 归因结果，零模型调用。喂模型的内容一律不含原始分数 / 分位段，
//! 分数只留在内部字段里。纯函数，同输入同输出。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::plain_score::{
    death_summary, death_tag, level_of, level_phrase, part_stats, percentile_of, rank_text,
    role_cn, ScoreLevel, StatContext, LEVEL_BEHIND_MAX,
};
use crate::match_analysis::js::{js_num_string, js_round, js_sort_order};
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::scoring::baseline::{lookup_thresholds, ScoringData};
use crate::match_analysis::scoring::death_attribution::DeathKind;
use crate::match_analysis::scoring::labels::VerdictLabel;
use crate::match_analysis::scoring::score::{select_verdicts, PlayerScore, VerdictCandidate};
use crate::match_analysis::scoring::sub_scores::{SubScoreKey, SUB_SCORE_KEYS};
use crate::match_analysis::snapshot::SnapshotPlayer;
use crate::match_analysis::timeline::geometry::fmt_time;
use crate::match_analysis::timeline::labels::side_label;
use crate::match_analysis::timeline::{visible_cards, CardKind, ReviewMode, TimelineCard};
use crate::match_analysis::{MatchAnalysis, MatchSnapshot, SnapshotTimeline};

/// 减责因素类别（TS `MitigatingFactorKind`）
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum MitigatingFactorKind {
    OffRole,
    FirstTimeChampion,
    TeamCollapse,
    Targeted,
}

impl MitigatingFactorKind {
    fn as_str(self) -> &'static str {
        match self {
            MitigatingFactorKind::OffRole => "off-role",
            MitigatingFactorKind::FirstTimeChampion => "first-time-champion",
            MitigatingFactorKind::TeamCollapse => "team-collapse",
            MitigatingFactorKind::Targeted => "targeted",
        }
    }
}

/// 一条减责因素
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MitigatingFactor {
    pub factor: MitigatingFactorKind,
    pub support: String,
}

/// 一条证据指标（`team_rank` / `note` / `card_id` 缺省不序列化，同 TS 可选字段）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceMetric {
    pub metric: String,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_rank: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
}

/// 名单上的一名玩家（TS `Verdict`）；`team_position` 为 LCU 原值字符串（`TOP` … `UNKNOWN`，可为空串）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub participant_id: i64,
    pub name: String,
    pub label: VerdictLabel,
    pub evidence_metrics: Vec<EvidenceMetric>,
    pub mitigating_factors: Vec<MitigatingFactor>,
    pub final_call: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub champion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_result: Option<String>,
}

/// 评分拆解里的一条死亡归责（`card_id` 无卡为 `None`）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreDeathLine {
    pub card_id: Option<String>,
    pub time: String,
    pub kind: DeathKind,
    pub responsibility: f64,
}

/// 评分拆解里的一个分项（`value` 仅内部使用，不进 prompt）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ScorePart {
    pub key: SubScoreKey,
    pub cn: String,
    pub value: f64,
    pub level: ScoreLevel,
    pub stats: Vec<String>,
}

/// 单个玩家的评分拆解（TS `ScoreBrief`）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreBrief {
    pub total: f64,
    pub band: String,
    pub label: VerdictLabel,
    pub role: String,
    pub rank: String,
    pub parts: Vec<ScorePart>,
    pub deaths: Option<Vec<ScoreDeathLine>>,
    pub death_summary: String,
    pub mitigation: Vec<String>,
}

/// 归因结果（TS `AttributionResult`）；`scores` 为全员评分拆解，重开局等无评分场景缺省
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Attribution {
    pub win_reason: String,
    pub verdicts: Vec<Verdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scores: Option<BTreeMap<i64, ScoreBrief>>,
}

/// 标签的中文（TS 字符串值）
pub fn label_str(label: VerdictLabel) -> &'static str {
    match label {
        VerdictLabel::Carry => "Carry",
        VerdictLabel::Tried => "尽力",
        VerdictLabel::Crime => "犯罪",
        VerdictLabel::Stomped => "被爆",
        VerdictLabel::Dragged => "被连累",
        VerdictLabel::Tethered => "缚地灵",
        VerdictLabel::Normal => "正常",
        VerdictLabel::Blameless => "甩锅",
        VerdictLabel::Dominant => "碾压",
    }
}

/// 分路的 TS 字符串值（`TOP` … `UNKNOWN`）
pub fn position_str(p: TeamPosition) -> &'static str {
    match p {
        TeamPosition::Top => "TOP",
        TeamPosition::Jungle => "JUNGLE",
        TeamPosition::Middle => "MIDDLE",
        TeamPosition::Bottom => "BOTTOM",
        TeamPosition::Utility => "UTILITY",
        TeamPosition::Unknown => "UNKNOWN",
    }
}

/// TS `Math.round(v * 10) / 10`
fn r1(v: f64) -> f64 {
    js_round(v * 10.0) / 10.0
}

/// 拆解：只列参与加总的分项，按 `SUB_SCORE_KEYS` 顺序（TS `toBrief`）
fn to_brief(
    s: &PlayerScore,
    p: &SnapshotPlayer,
    a: &MatchAnalysis,
    data: &ScoringData,
    death_cards: &[&TimelineCard],
    fight_cards: &[&TimelineCard],
) -> ScoreBrief {
    let snapshot = &a.snapshot;
    let has_lanes = snapshot.mode_context.has_lanes;
    let metrics = a
        .timeline
        .as_ref()
        .and_then(|t| t.metrics.get(&s.participant_id));
    let kinds: Option<Vec<DeathKind>> = s
        .deaths
        .as_ref()
        .map(|d| d.iter().map(|x| x.kind).collect());
    let ctx = StatContext {
        player: p.into(),
        metrics,
        minutes: snapshot.duration_seconds as f64 / 60.0,
        fights: fight_cards.iter().map(|c| c.subjects.as_slice()).collect(),
        deaths: kinds.clone(),
        has_lanes,
        partner_absences: a.timeline.as_ref().map(|t| {
            t.deaths
                .iter()
                .filter(|d| {
                    d.absent_partner
                        .as_ref()
                        .is_some_and(|ap| ap.participant_id == s.participant_id)
                })
                .count()
        }),
        position: Some(p.team_position),
    };
    let parts = SUB_SCORE_KEYS
        .iter()
        .filter_map(|k| {
            let sub = s.sub.get(*k)?;
            s.contributions.get(*k)?;
            let value = r1(sub);
            Some(ScorePart {
                key: *k,
                cn: k.cn().to_string(),
                value,
                level: level_of(value),
                stats: part_stats(*k, &ctx),
            })
        })
        .collect();
    let deaths = s.deaths.as_ref().map(|ds| {
        ds.iter()
            .map(|d| ScoreDeathLine {
                card_id: death_cards
                    .iter()
                    .find(|c| {
                        c.subjects.first() == Some(&d.victim_id)
                            && (c.minute * 60000.0 - d.timestamp as f64).abs() < 1.0
                    })
                    .map(|c| c.id.clone()),
                time: fmt_time(d.timestamp as f64),
                kind: d.kind,
                responsibility: d.responsibility,
            })
            .collect()
    });
    // 分位与判标签用同一阈值格（同队列×位置×是否有时间线）
    let cell = lookup_thresholds(
        &data.thresholds,
        snapshot.queue_id,
        p.team_position,
        has_lanes,
        metrics.is_some(),
    );
    ScoreBrief {
        total: r1(s.total),
        band: s.band.clone(),
        label: s.label,
        role: role_cn(p.team_position, has_lanes).to_string(),
        rank: rank_text(percentile_of(s.total, &cell.total)),
        parts,
        deaths,
        death_summary: death_summary(kinds.as_deref(), p.deaths),
        // 减责证据只对被爆有意义，其余标签不展示
        mitigation: if s.label == VerdictLabel::Stomped {
            s.mitigation.reasons.clone()
        } else {
            vec![]
        },
    }
}

/// TS `toVerdict`
fn to_verdict(s: &PlayerScore, p: &SnapshotPlayer, brief: &ScoreBrief) -> Verdict {
    let mut top: Vec<&ScorePart> = brief.parts.iter().collect();
    top.sort_by(|a, b| js_sort_order(b.value.abs() - a.value.abs()));
    let headline = top
        .iter()
        .take(2)
        .map(|x| format!("{}{}", x.cn, x.level.as_str()))
        .collect::<Vec<_>>()
        .join("、");
    let metric = |name: &str, value: f64| EvidenceMetric {
        metric: name.into(),
        value,
        team_rank: None,
        note: None,
        card_id: None,
    };
    Verdict {
        participant_id: s.participant_id,
        name: p.name.clone(),
        label: s.label,
        evidence_metrics: vec![
            metric("kda", p.kda),
            metric("deaths", p.deaths as f64),
            metric("killParticipation", p.kill_participation),
        ],
        mitigating_factors: if s.label == VerdictLabel::Stomped {
            s.mitigation
                .reasons
                .iter()
                .map(|r| MitigatingFactor {
                    factor: MitigatingFactorKind::TeamCollapse,
                    support: r.clone(),
                })
                .collect()
        } else {
            vec![]
        },
        final_call: format!(
            "{}：{}{}",
            label_str(s.label),
            brief.rank,
            if headline.is_empty() {
                String::new()
            } else {
                format!("，{headline}")
            }
        ),
        champion: Some(p.champion.clone()),
        team_position: Some(position_str(p.team_position).to_string()),
        team_result: Some(if p.win { "胜方" } else { "败方" }.to_string()),
    }
}

/// 胜负因果模板句（TS `winReasonSkeleton`）：胜败两队分项队均差距最大的一项 + 整局可见的 T/F 卡
pub fn win_reason_skeleton(
    snapshot: &MatchSnapshot,
    timeline: Option<&SnapshotTimeline>,
    scores: &[PlayerScore],
) -> String {
    let win = snapshot.players.iter().find(|p| p.win).map(|p| p.team_id);
    let lose = snapshot.players.iter().find(|p| !p.win).map(|p| p.team_id);
    let (Some(win), Some(lose)) = (win, lose) else {
        return "胜负信息缺失，仅按评分点名。".to_string();
    };
    let team_of: HashMap<i64, i64> = snapshot
        .players
        .iter()
        .map(|p| (p.participant_id, p.team_id))
        .collect();
    let team_mean = |team: i64, k: SubScoreKey| -> Option<f64> {
        let v: Vec<f64> = scores
            .iter()
            .filter(|s| {
                team_of.get(&s.participant_id) == Some(&team) && s.contributions.get(k).is_some()
            })
            .filter_map(|s| s.sub.get(k))
            .collect();
        (!v.is_empty()).then(|| v.iter().fold(0.0, |a, b| a + b) / v.len() as f64)
    };
    let mut best: Option<(SubScoreKey, f64, f64)> = None;
    for k in SUB_SCORE_KEYS {
        let (Some(a), Some(b)) = (team_mean(win, k), team_mean(lose, k)) else {
            continue;
        };
        let better = match best {
            None => true,
            Some((_, ba, bb)) => a - b > ba - bb,
        };
        if better {
            best = Some((k, a, b));
        }
    }
    let mut text = match best {
        None => format!("{}获胜", side_label(win)),
        Some((k, a, b)) if a - b > 0.0 => format!("{}在{}上优势最大", side_label(win), k.cn()),
        Some((k, _, _)) => format!(
            "{}获胜，但没有哪一项整体占优（差距最小的是{}）",
            side_label(win),
            k.cn()
        ),
    };
    let shown: Vec<&TimelineCard> = timeline
        .map(|t| visible_cards(&t.cards, ReviewMode::Overview, None, None))
        .unwrap_or_default();
    let turn = shown.iter().find(|c| c.kind == CardKind::Turn);
    let mut fights: Vec<&&TimelineCard> =
        shown.iter().filter(|c| c.kind == CardKind::Fight).collect();
    fights.sort_by(|x, y| js_sort_order(y.weight - x.weight));
    let cites: Vec<String> = [
        turn.map(|c| format!("[{}] 经济转折", c.id)),
        fights.first().map(|c| format!("[{}] 关键团战", c.id)),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !cites.is_empty() {
        text.push_str(&format!("；{}", cites.join("，")));
    }
    format!("{text}。")
}

/// 由分析结果确定性生成归因骨架（TS `buildScoredAttribution`）
pub fn build_scored_attribution(a: &MatchAnalysis, data: &ScoringData) -> Attribution {
    let cards: &[TimelineCard] = a.timeline.as_ref().map_or(&[], |t| t.cards.as_slice());
    let death_cards: Vec<&TimelineCard> =
        cards.iter().filter(|c| c.kind == CardKind::Death).collect();
    let fight_cards: Vec<&TimelineCard> =
        cards.iter().filter(|c| c.kind == CardKind::Fight).collect();
    let by_id: HashMap<i64, &SnapshotPlayer> = a
        .snapshot
        .players
        .iter()
        .map(|p| (p.participant_id, p))
        .collect();
    let mut briefs: BTreeMap<i64, ScoreBrief> = BTreeMap::new();
    for s in &a.scores {
        if let Some(p) = by_id.get(&s.participant_id) {
            briefs.insert(
                s.participant_id,
                to_brief(s, p, a, data, &death_cards, &fight_cards),
            );
        }
    }
    let candidates: Vec<VerdictCandidate> = a
        .snapshot
        .players
        .iter()
        .map(VerdictCandidate::from)
        .collect();
    let verdicts = select_verdicts(&candidates, &a.scores)
        .iter()
        .filter_map(|v| {
            let p = by_id.get(&v.score.participant_id)?;
            Some(to_verdict(&v.score, p, &briefs[&v.score.participant_id]))
        })
        .collect();
    Attribution {
        win_reason: win_reason_skeleton(&a.snapshot, a.timeline.as_ref(), &a.scores),
        verdicts,
        scores: Some(briefs),
    }
}

/// 被连累玩家在材料里列出的短板分项上限
const WEAKNESS_LIMIT: usize = 2;

/// 【表现评估】块标题行
pub const SCORE_BLOCK_HEADER: &str =
    "【表现评估】（系统按国服同位置大盘算好的结论：label、等级词与数据只能照抄，禁止换算成分数）";

/// 有【表现评估】时两种 Stage 2 prompt 共用的硬规则
pub const PLAIN_SCORE_RULES: &str = concat!(
    "- 禁止写任何分数、分位、标准差、z 值（如“总分 -0.2”“P30”“对线 -1.9”）；只能用材料里的等级词和具体数据。\n",
    "- 分路只能照抄材料里的位置，禁止写别的位置。\n",
    "- 阵亡的责任只能按材料里的分类转述：标“自身问题”的不得说成被连累。"
);

/// 分项一行的「等级（数据）」尾巴
fn with_stats(head: &str, stats: &[String]) -> String {
    if stats.is_empty() {
        head.to_string()
    } else {
        format!("{head}（{}）", stats.join("、"))
    }
}

/// 渲染【表现评估】（TS `renderScoreBlock`）。`visible` 为当前 prompt 可见的卡片编号；不可见的 D 卡只写时间（`None` = 全不写）
pub fn render_score_block(
    rows: &[(&str, &ScoreBrief)],
    visible: Option<&HashSet<String>>,
) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut lines = vec![SCORE_BLOCK_HEADER.to_string()];
    for (name, b) in rows {
        lines.push(format!(
            "- {}",
            [
                b.role.as_str(),
                name,
                label_str(b.label),
                &format!("整体：{}", b.rank)
            ]
            .join("｜")
        ));
        for x in &b.parts {
            lines.push(format!(
                "  {}：{}",
                x.cn,
                with_stats(&level_phrase(x.level), &x.stats)
            ));
        }
        if !b.mitigation.is_empty() {
            lines.push(format!("  减责证据：{}", b.mitigation.join("；")));
        }
        // 被连累不需要证据，但锐评要点出不足：列出落后及以下、最低的至多 2 项
        if matches!(b.label, VerdictLabel::Dragged | VerdictLabel::Blameless) {
            let mut weak: Vec<&ScorePart> = b
                .parts
                .iter()
                .filter(|x| x.value <= LEVEL_BEHIND_MAX)
                .collect();
            weak.sort_by(|a, c| js_sort_order(a.value - c.value));
            let weak: Vec<String> = weak
                .iter()
                .take(WEAKNESS_LIMIT)
                .map(|x| with_stats(&format!("{}{}", x.cn, x.level.as_str()), &x.stats))
                .collect();
            if !weak.is_empty() {
                lines.push(format!("  短板：{}", weak.join("、")));
            }
        }
        lines.push(format!("  阵亡情况：{}", b.death_summary));
        if let Some(ds) = b.deaths.as_ref().filter(|d| !d.is_empty()) {
            let items: Vec<String> = ds
                .iter()
                .map(|d| {
                    let id = match (&d.card_id, visible) {
                        (Some(id), Some(v)) if v.contains(id) => format!("[{id}] "),
                        _ => String::new(),
                    };
                    format!("{id}{} {}", d.time, death_tag(d.kind))
                })
                .collect();
            lines.push(format!("  阵亡明细：{}", items.join("；")));
        }
    }
    lines.join("\n")
}

/// JS `JSON.stringify(string)`
fn json_str(s: &str) -> String {
    serde_json::to_string(s).expect("字符串总能序列化")
}

/// JS `JSON.stringify(verdict)`：键序同 TS `toVerdict`，可选字段缺省不写，数字按 JS 口径
pub fn verdict_json(v: &Verdict) -> String {
    let metrics: Vec<String> = v
        .evidence_metrics
        .iter()
        .map(|m| {
            let mut s = format!(
                "{{\"metric\":{},\"value\":{}",
                json_str(&m.metric),
                js_num_string(m.value)
            );
            if let Some(r) = m.team_rank {
                s.push_str(&format!(",\"teamRank\":{r}"));
            }
            if let Some(n) = &m.note {
                s.push_str(&format!(",\"note\":{}", json_str(n)));
            }
            if let Some(c) = &m.card_id {
                s.push_str(&format!(",\"cardId\":{}", json_str(c)));
            }
            s.push('}');
            s
        })
        .collect();
    let factors: Vec<String> = v
        .mitigating_factors
        .iter()
        .map(|f| {
            format!(
                "{{\"factor\":{},\"support\":{}}}",
                json_str(f.factor.as_str()),
                json_str(&f.support)
            )
        })
        .collect();
    let mut s = format!(
        "{{\"participantId\":{},\"name\":{},\"label\":{},\"evidenceMetrics\":[{}],\"mitigatingFactors\":[{}],\"finalCall\":{}",
        v.participant_id,
        json_str(&v.name),
        json_str(label_str(v.label)),
        metrics.join(","),
        factors.join(","),
        json_str(&v.final_call)
    );
    for (k, val) in [
        ("champion", &v.champion),
        ("teamPosition", &v.team_position),
        ("teamResult", &v.team_result),
    ] {
        if let Some(x) = val {
            s.push_str(&format!(",\"{k}\":{}", json_str(x)));
        }
    }
    s.push('}');
    s
}

/// JS `JSON.stringify({ winReason, verdicts })`
pub fn attribution_json(win_reason: &str, verdicts: &[Verdict]) -> String {
    let vs: Vec<String> = verdicts.iter().map(verdict_json).collect();
    format!(
        "{{\"winReason\":{},\"verdicts\":[{}]}}",
        json_str(win_reason),
        vs.join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_review::prompt::fixtures::scoring_analysis;
    use crate::match_analysis::scoring::baseline::{ScoringData, DEFAULT_SCORING_DATA};
    use crate::match_analysis::scoring::death_attribution::DeathKind;

    /// 原始分数的痕迹：分位段、带符号一位小数、"总分"（TS `RAW_SCORE`）
    fn has_raw_score(s: &str) -> bool {
        let re = regex::Regex::new(r"P[0-9]0|[-+][0-9]+\.[0-9]|总分|分项分").unwrap();
        re.is_match(s)
    }

    fn empty() -> ScoringData {
        ScoringData::default()
    }

    #[test]
    fn roster_has_4_to_7_with_me_backfilled_and_template_final_call() {
        let a = build_scored_attribution(&scoring_analysis(false, &empty()), &empty());
        assert!((4..=7).contains(&a.verdicts.len()));
        assert!(a.verdicts.iter().any(|v| v.participant_id == 1));
        let head = regex::Regex::new(r"^[^：]+：大约处于同位置玩家的[前后] [0-9]+%").unwrap();
        for v in &a.verdicts {
            assert_eq!(
                v.evidence_metrics
                    .iter()
                    .map(|m| m.metric.as_str())
                    .collect::<Vec<_>>(),
                ["kda", "deaths", "killParticipation"]
            );
            assert!(v
                .final_call
                .starts_with(&format!("{}：", label_str(v.label))));
            assert!(head.is_match(&v.final_call));
            assert!(v.champion.as_deref().is_some_and(|c| !c.is_empty()));
            assert_eq!(
                v.team_result.as_deref(),
                Some(if v.participant_id <= 5 {
                    "胜方"
                } else {
                    "败方"
                })
            );
        }
    }

    #[test]
    fn model_facing_json_has_no_raw_scores() {
        let a = build_scored_attribution(&scoring_analysis(false, &empty()), &empty());
        assert!(!has_raw_score(&attribution_json(
            &a.win_reason,
            &a.verdicts
        )));
    }

    #[test]
    fn everyone_has_a_brief_with_role_and_no_timeline_deaths() {
        let a = build_scored_attribution(&scoring_analysis(false, &empty()), &empty());
        let s = a.scores.as_ref().unwrap();
        assert_eq!(s.len(), 10);
        assert!(s[&1].deaths.is_none());
        assert_eq!(s[&1].death_summary, "阵亡 10 次（无时间线，无法细分）");
        assert_eq!(s[&4].role, "下路（ADC）");
        assert!(s[&1].total.is_finite());
    }

    #[test]
    fn win_reason_is_winner_view_and_deterministic() {
        let an = scoring_analysis(false, &empty());
        let a = build_scored_attribution(&an, &empty());
        assert!(a.win_reason.starts_with("蓝方"));
        assert_eq!(build_scored_attribution(&an, &empty()), a);
    }

    #[test]
    fn neutral_wording_when_winners_trail_everywhere() {
        let mut g = crate::match_analysis::test_support::make_scoring_game();
        let poor = serde_json::json!({ "kills": 0, "deaths": 10, "assists": 0, "totalDamageDealtToChampions": 1000, "goldEarned": 5000, "damageDealtToObjectives": 0, "timeCCingOthers": 0, "visionScore": 0, "totalMinionsKilled": 10, "neutralMinionsKilled": 0 });
        for p in g["participants"].as_array_mut().unwrap() {
            if p["participantId"].as_i64().unwrap() <= 5 {
                crate::match_analysis::test_support::merge_shallow(&mut p["stats"], poor.clone());
            }
        }
        let game: crate::match_analysis::input::LcuGame = serde_json::from_value(g).unwrap();
        let input =
            crate::match_analysis::from_lcu(&game, None, &Default::default(), game.queried_puuid());
        let an = crate::match_analysis::analyze_for_comparison(
            &input,
            crate::match_analysis::LabelMode::Legacy,
            &DEFAULT_SCORING_DATA,
        );
        let w = build_scored_attribution(&an, &DEFAULT_SCORING_DATA).win_reason;
        assert!(!w.contains("优势最大"));
        assert_eq!(w, "蓝方获胜，但没有哪一项整体占优（差距最小的是视野）。");
    }

    #[test]
    fn timeline_deaths_carry_card_id_and_kind() {
        let a = build_scored_attribution(&scoring_analysis(true, &empty()), &empty());
        let b = &a.scores.as_ref().unwrap()[&6];
        assert_eq!(
            b.deaths,
            Some(vec![ScoreDeathLine {
                card_id: Some("D1".into()),
                time: "5:00".into(),
                kind: DeathKind::Solo,
                responsibility: 1.0
            }])
        );
        assert_eq!(b.death_summary, "1 次阵亡：被对位单杀 1 次（自身问题）");
    }

    fn brief() -> ScoreBrief {
        ScoreBrief {
            total: -0.9,
            band: "P10~P20".into(),
            label: VerdictLabel::Stomped,
            role: "下路（ADC）".into(),
            rank: "大约处于同位置玩家的后 15%".into(),
            parts: vec![
                ScorePart {
                    key: SubScoreKey::Lane,
                    cn: "对线".into(),
                    value: -1.6,
                    level: ScoreLevel::FarBehind,
                    stats: vec!["14 分钟对位经济落后 1209".into(), "补刀落后 39".into()],
                },
                ScorePart {
                    key: SubScoreKey::Teamfight,
                    cn: "团战".into(),
                    value: 0.3,
                    level: ScoreLevel::Even,
                    stats: vec![],
                },
            ],
            deaths: Some(vec![
                ScoreDeathLine {
                    card_id: Some("D3".into()),
                    time: "14:32".into(),
                    kind: DeathKind::Solo,
                    responsibility: 1.0,
                },
                ScoreDeathLine {
                    card_id: Some("D9".into()),
                    time: "20:10".into(),
                    kind: DeathKind::Fight,
                    responsibility: 0.6,
                },
            ]),
            death_summary: "2 次阵亡：被对位单杀 1 次（自身问题）、团战中阵亡 1 次".into(),
            mitigation: vec!["阵亡 4 次中 2 次是被抓或队友先倒下".into()],
        }
    }

    #[test]
    fn score_block_renders_role_rank_levels_mitigation_and_visible_deaths() {
        let visible: std::collections::HashSet<String> = ["D3".to_string()].into_iter().collect();
        let b = brief();
        assert_eq!(
            render_score_block(&[("玩家4#0000", &b)], Some(&visible)),
            [
                SCORE_BLOCK_HEADER,
                "- 下路（ADC）｜玩家4#0000｜被爆｜整体：大约处于同位置玩家的后 15%",
                "  对线：大幅落后同位置同英雄的平均水平（14 分钟对位经济落后 1209、补刀落后 39）",
                "  团战：与同位置同英雄的平均水平持平",
                "  减责证据：阵亡 4 次中 2 次是被抓或队友先倒下",
                "  阵亡情况：2 次阵亡：被对位单杀 1 次（自身问题）、团战中阵亡 1 次",
                "  阵亡明细：[D3] 14:32 被对位单杀（自身问题）；20:10 团战中阵亡",
            ]
            .join("\n")
        );
        assert!(!has_raw_score(&render_score_block(&[("A", &b)], None)));
    }

    #[test]
    fn score_block_without_timeline_or_deaths() {
        let no_tl = ScoreBrief {
            deaths: None,
            death_summary: "阵亡 7 次（无时间线，无法细分）".into(),
            mitigation: vec![],
            ..brief()
        };
        let s = render_score_block(&[("A", &no_tl)], None);
        assert!(s.contains("  阵亡情况：阵亡 7 次（无时间线，无法细分）"));
        assert!(!s.contains("阵亡明细") && !s.contains("减责证据"));
        let none = ScoreBrief {
            deaths: Some(vec![]),
            death_summary: "本局未阵亡".into(),
            ..brief()
        };
        let s = render_score_block(&[("A", &none)], None);
        assert!(s.contains("  阵亡情况：本局未阵亡") && !s.contains("阵亡明细"));
    }

    #[test]
    fn score_block_lists_weaknesses_for_dragged_players() {
        let part = |k: SubScoreKey, cn: &str, v: f64, l: ScoreLevel, st: &[&str]| ScorePart {
            key: k,
            cn: cn.into(),
            value: v,
            level: l,
            stats: st.iter().map(|s| s.to_string()).collect(),
        };
        let carry = ScoreBrief {
            total: 0.1,
            band: "P50~P60".into(),
            label: VerdictLabel::Dragged,
            parts: vec![
                part(
                    SubScoreKey::Lane,
                    "对线",
                    -1.8,
                    ScoreLevel::FarBehind,
                    &["补刀落后 39"],
                ),
                part(
                    SubScoreKey::Teamfight,
                    "团战",
                    1.9,
                    ScoreLevel::FarAhead,
                    &[],
                ),
                part(
                    SubScoreKey::DeathQuality,
                    "死亡质量",
                    -1.0,
                    ScoreLevel::Behind,
                    &["阵亡 11 次"],
                ),
                part(SubScoreKey::Growth, "发育", -0.4, ScoreLevel::Even, &[]),
            ],
            deaths: Some(vec![]),
            death_summary: "本局未阵亡".into(),
            mitigation: vec![],
            ..brief()
        };
        assert!(render_score_block(&[("A", &carry)], None)
            .contains("  短板：对线大幅落后（补刀落后 39）、死亡质量落后（阵亡 11 次）"));
        let clean = ScoreBrief {
            parts: carry
                .parts
                .iter()
                .filter(|x| x.value > -0.5)
                .cloned()
                .collect(),
            ..carry.clone()
        };
        assert!(!render_score_block(&[("A", &clean)], None).contains("短板"));
        assert_eq!(render_score_block(&[], None), "");
    }

    #[test]
    fn verdict_json_matches_js_stringify() {
        let v = Verdict {
            participant_id: 4,
            name: "玩家4#0000".into(),
            label: VerdictLabel::Tried,
            evidence_metrics: vec![
                EvidenceMetric {
                    metric: "kda".into(),
                    value: 2.5,
                    team_rank: Some(1),
                    note: None,
                    card_id: None,
                },
                EvidenceMetric {
                    metric: "deaths".into(),
                    value: 7.0,
                    team_rank: None,
                    note: None,
                    card_id: None,
                },
            ],
            mitigating_factors: vec![MitigatingFactor {
                factor: MitigatingFactorKind::TeamCollapse,
                support: "x\"y".into(),
            }],
            final_call: "输出拉满".into(),
            champion: Some("英雄4".into()),
            team_position: Some("BOTTOM".into()),
            team_result: Some("胜方".into()),
        };
        assert_eq!(
            verdict_json(&v),
            r#"{"participantId":4,"name":"玩家4#0000","label":"尽力","evidenceMetrics":[{"metric":"kda","value":2.5,"teamRank":1},{"metric":"deaths","value":7}],"mitigatingFactors":[{"factor":"team-collapse","support":"x\"y"}],"finalCall":"输出拉满","champion":"英雄4","teamPosition":"BOTTOM","teamResult":"胜方"}"#
        );
        assert_eq!(
            attribution_json("w", &[]),
            r#"{"winReason":"w","verdicts":[]}"#
        );
    }
}
