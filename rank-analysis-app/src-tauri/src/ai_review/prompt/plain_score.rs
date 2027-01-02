//! # 评分结果的「人话」表述（TS `matchDetail/plainScore.ts`，只用于喂模型的材料）
//!
//! 分数 → 等级词，总分分位 → 「前/后 X%」，死亡归责 → 带责任的归类，每个分项配 1~2 条真实数据。

use serde::{Deserialize, Serialize};

use crate::match_analysis::js::{js_num_string, js_round};
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::scoring::death_attribution::DeathKind;
use crate::match_analysis::scoring::metrics::TimelineMetricValues;
use crate::match_analysis::scoring::sub_scores::SubScoreKey;
use crate::match_analysis::snapshot::SnapshotPlayer;

/// 分项等级阈值（单位：基准标准差）
pub const LEVEL_FAR_BEHIND_MAX: f64 = -1.5;
pub const LEVEL_BEHIND_MAX: f64 = -0.5;
pub const LEVEL_EVEN_BELOW: f64 = 0.5;
pub const LEVEL_AHEAD_BELOW: f64 = 1.5;

/// 等级词（TS `ScoreLevel`），序列化为中文
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoreLevel {
    #[serde(rename = "大幅落后")]
    FarBehind,
    #[serde(rename = "落后")]
    Behind,
    #[serde(rename = "持平")]
    Even,
    #[serde(rename = "领先")]
    Ahead,
    #[serde(rename = "大幅领先")]
    FarAhead,
}

impl ScoreLevel {
    /// 中文等级词
    pub fn as_str(self) -> &'static str {
        match self {
            ScoreLevel::FarBehind => "大幅落后",
            ScoreLevel::Behind => "落后",
            ScoreLevel::Even => "持平",
            ScoreLevel::Ahead => "领先",
            ScoreLevel::FarAhead => "大幅领先",
        }
    }
}

/// 分项分 → 等级词（边界含在落后一侧）
pub fn level_of(v: f64) -> ScoreLevel {
    if v <= LEVEL_FAR_BEHIND_MAX {
        ScoreLevel::FarBehind
    } else if v <= LEVEL_BEHIND_MAX {
        ScoreLevel::Behind
    } else if v < LEVEL_EVEN_BELOW {
        ScoreLevel::Even
    } else if v < LEVEL_AHEAD_BELOW {
        ScoreLevel::Ahead
    } else {
        ScoreLevel::FarAhead
    }
}

/// 等级词 → 完整措辞
pub fn level_phrase(level: ScoreLevel) -> String {
    if level == ScoreLevel::Even {
        "与同位置同英雄的平均水平持平".to_string()
    } else {
        format!("{}同位置同英雄的平均水平", level.as_str())
    }
}

const RANK_STEP: f64 = 5.0;
const RANK_MIN: f64 = 5.0;
const RANK_MAX: f64 = 95.0;

/// 总分在十分位里的近似百分位（相邻十分位间线性插值，两端夹到 5 / 95）
pub fn percentile_of(total: f64, d: &[f64]) -> f64 {
    let k = d.iter().filter(|x| **x <= total).count();
    if k == 0 {
        return RANK_MIN;
    }
    if k >= d.len() {
        return RANK_MAX;
    }
    let lo = d[k - 1];
    let hi = d[k];
    10.0 * k as f64
        + if hi > lo {
            (10.0 * (total - lo)) / (hi - lo)
        } else {
            0.0
        }
}

/// 百分位 → 「大约处于同位置玩家的前/后 X%」（取整到 5；≥ 50 用「前」）
pub fn rank_text(p: f64) -> String {
    let r = RANK_MAX.min(RANK_MIN.max(js_round(p / RANK_STEP) * RANK_STEP));
    if r >= 50.0 {
        format!("大约处于同位置玩家的前 {}%", js_num_string(100.0 - r))
    } else {
        format!("大约处于同位置玩家的后 {}%", js_num_string(r))
    }
}

/// 分路中文名；无分路模式为「无分路」，有分路但推不出为「分路未知」
pub fn role_cn(position: TeamPosition, has_lanes: bool) -> &'static str {
    if !has_lanes {
        return "无分路";
    }
    match position {
        TeamPosition::Top => "上单",
        TeamPosition::Jungle => "打野",
        TeamPosition::Middle => "中单",
        TeamPosition::Bottom => "下路（ADC）",
        TeamPosition::Utility => "辅助",
        TeamPosition::Unknown => "分路未知",
    }
}

/// 阵亡类型 → (人话名称, 本人责任)（TS `DEATH_PLAIN`）
pub fn death_plain(kind: DeathKind) -> (&'static str, Option<&'static str>) {
    match kind {
        DeathKind::Isolated => ("孤立被杀", Some("自身问题")),
        DeathKind::Solo => ("被对位单杀", Some("自身问题")),
        DeathKind::Ganked => ("被对面打野/游走抓", Some("部分责任")),
        DeathKind::Collapse => ("队友先倒下后阵亡", Some("情有可原")),
        DeathKind::Fight => ("团战中阵亡", None),
        DeathKind::Other => ("其他", None),
    }
}

/// 归类展示顺序：自身问题 → 部分责任 → 情有可原 → 中性
const DEATH_ORDER: [DeathKind; 6] = [
    DeathKind::Isolated,
    DeathKind::Solo,
    DeathKind::Ganked,
    DeathKind::Collapse,
    DeathKind::Fight,
    DeathKind::Other,
];

/// 单次阵亡的人话，如「被对位单杀（自身问题）」
pub fn death_tag(kind: DeathKind) -> String {
    match death_plain(kind) {
        (name, Some(tag)) => format!("{name}（{tag}）"),
        (name, None) => name.to_string(),
    }
}

/// 阵亡归类小结（`kinds` 无时间线为 `None`；`lcu_deaths` 仅无时间线时使用）
pub fn death_summary(kinds: Option<&[DeathKind]>, lcu_deaths: i64) -> String {
    let Some(kinds) = kinds else {
        return format!("阵亡 {lcu_deaths} 次（无时间线，无法细分）");
    };
    if kinds.is_empty() {
        return "本局未阵亡".to_string();
    }
    let parts: Vec<String> = DEATH_ORDER
        .iter()
        .filter_map(|k| {
            let n = kinds.iter().filter(|x| *x == k).count();
            (n > 0).then(|| match death_plain(*k) {
                (name, Some(tag)) => format!("{name} {n} 次（{tag}）"),
                (name, None) => format!("{name} {n} 次"),
            })
        })
        .collect();
    format!("{} 次阵亡：{}", kinds.len(), parts.join("、"))
}

/// 分项数据所需的玩家字段（快照玩家行的子集；`kill_participation` 已是百分数）
#[derive(Debug, Clone, PartialEq)]
pub struct StatPlayer {
    pub participant_id: i64,
    pub deaths: i64,
    pub kill_participation: f64,
    pub csm: f64,
    pub gpm: f64,
    pub dpm: f64,
    pub damage: i64,
    pub gold: i64,
    pub ward_score: Option<i64>,
    pub objective_damage: Option<i64>,
}

impl From<&SnapshotPlayer> for StatPlayer {
    fn from(p: &SnapshotPlayer) -> Self {
        StatPlayer {
            participant_id: p.participant_id,
            deaths: p.deaths,
            kill_participation: p.kill_participation,
            csm: p.csm,
            gpm: p.gpm,
            dpm: p.dpm,
            damage: p.damage,
            gold: p.gold,
            ward_score: p.ward_score,
            objective_damage: p.objective_damage,
        }
    }
}

/// 分项数据的上下文（TS `StatContext`）
///
/// - `fights`: 团战卡的在场玩家（`subjects`）
/// - `deaths`: 本人阵亡类型；无时间线为 `None`
/// - `partner_absences`: 作为缺位搭档被分担责任的次数；无时间线为 `None`
#[derive(Debug, Clone)]
pub struct StatContext<'a> {
    pub player: StatPlayer,
    pub metrics: Option<&'a TimelineMetricValues>,
    pub minutes: f64,
    pub fights: Vec<&'a [i64]>,
    pub deaths: Option<Vec<DeathKind>>,
    pub has_lanes: bool,
    pub partner_absences: Option<usize>,
    pub position: Option<TeamPosition>,
}

/// TS `Math.round(v * 10) / 10`
fn r1(v: f64) -> f64 {
    js_round(v * 10.0) / 10.0
}

/// 差值的人话：领先 / 落后 / 持平（整数）
fn diff_word(v: f64) -> String {
    let n = js_round(v);
    if n > 0.0 {
        format!("领先 {}", js_num_string(n))
    } else if n < 0.0 {
        format!("落后 {}", js_num_string(-n))
    } else {
        "持平".to_string()
    }
}

/// 驱动某分项的 1~2 条真实数据（TS `partStats`）；拿不到的项跳过
pub fn part_stats(key: SubScoreKey, c: &StatContext<'_>) -> Vec<String> {
    let p = &c.player;
    let m = c.metrics;
    let per_min = |value: f64| {
        if c.minutes > 0.0 {
            Some(value / c.minutes)
        } else {
            None
        }
    };
    let mut out: Vec<Option<String>> = Vec::new();
    match key {
        SubScoreKey::Lane => {
            out.push(
                m.and_then(|m| m.gold_diff14)
                    .map(|v| format!("14 分钟对位经济{}", diff_word(v))),
            );
            out.push(
                m.and_then(|m| m.cs_diff14)
                    .map(|v| format!("补刀{}", diff_word(v))),
            );
        }
        SubScoreKey::Teamfight => {
            out.push(Some(format!(
                "参团率 {}%",
                js_num_string(p.kill_participation)
            )));
            if !c.fights.is_empty() {
                let absent = c
                    .fights
                    .iter()
                    .filter(|f| !f.contains(&p.participant_id))
                    .count();
                out.push(Some(format!("{} 场团战缺席 {absent} 场", c.fights.len())));
            }
        }
        SubScoreKey::DeathQuality => {
            out.push(Some(format!("阵亡 {} 次", p.deaths)));
            if let Some(d) = &c.deaths {
                if p.deaths > 0 {
                    let own = d
                        .iter()
                        .filter(|k| matches!(k, DeathKind::Isolated | DeathKind::Solo))
                        .count();
                    out.push(Some(format!("其中自身问题 {own} 次")));
                }
            }
            // 缺位分担也计入死亡质量，不写出来模型会对着「只死 2 次」解释不了低分
            if let Some(n) = c.partner_absences.filter(|n| *n > 0) {
                out.push(Some(format!("下路搭档阵亡时不在身边 {n} 次")));
            }
        }
        SubScoreKey::Growth => {
            if c.has_lanes {
                out.push(Some(format!("每分钟补刀 {}", js_num_string(r1(p.csm)))));
                out.push(Some(format!(
                    "每分钟经济 {}",
                    js_num_string(js_round(p.gpm))
                )));
            } else {
                out.push(Some(format!(
                    "每分钟伤害 {}",
                    js_num_string(js_round(p.dpm))
                )));
                out.push((p.gold > 0).then(|| {
                    format!(
                        "伤害经济比 {}",
                        js_num_string(r1(p.damage as f64 / p.gold as f64))
                    )
                }));
            }
        }
        SubScoreKey::Resources => {
            let obj_per_min = p.objective_damage.and_then(|v| per_min(v as f64));
            out.push(m.and_then(|m| m.objective_participation).map(|v| {
                format!(
                    "己方大型野怪资源在场率 {}%",
                    js_num_string(js_round(v * 100.0))
                )
            }));
            out.push(
                obj_per_min
                    .map(|v| format!("每分钟对建筑/野怪伤害 {}", js_num_string(js_round(v)))),
            );
        }
        SubScoreKey::Duty => {
            // 与 dutyScore 的位置口径一致：打野看抓人、中单/辅助看游走
            let roam = m
                .and_then(|m| m.roam_kills)
                .map(|v| format!("对线期离线参与击杀 {} 次", js_num_string(v)));
            match c.position {
                Some(TeamPosition::Jungle) => out.push(
                    m.and_then(|m| m.gank_kills)
                        .map(|v| format!("对线期到线上参与击杀 {} 次", js_num_string(v))),
                ),
                Some(TeamPosition::Middle) | Some(TeamPosition::Utility) => out.push(roam),
                _ => {}
            }
        }
        SubScoreKey::Vision => {
            let ward_per_min = p.ward_score.and_then(|v| per_min(v as f64));
            out.push(ward_per_min.map(|v| format!("每分钟视野得分 {}", js_num_string(r1(v)))));
            out.push(
                m.and_then(|m| m.control_wards_per_min)
                    .map(|v| format!("插控制守卫 {} 个", js_num_string(js_round(v * c.minutes)))),
            );
        }
    }
    out.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::scoring::death_attribution::DeathKind as K;

    #[test]
    fn levels_split_at_thresholds_with_boundaries_on_behind_side() {
        for (v, l) in [
            (-1.5, "大幅落后"),
            (-1.49, "落后"),
            (-0.5, "落后"),
            (-0.49, "持平"),
            (0.49, "持平"),
            (0.5, "领先"),
            (1.49, "领先"),
            (1.5, "大幅领先"),
        ] {
            assert_eq!(level_of(v).as_str(), l, "{v}");
        }
        assert_eq!(
            level_phrase(ScoreLevel::FarBehind),
            "大幅落后同位置同英雄的平均水平"
        );
        assert_eq!(
            level_phrase(ScoreLevel::Ahead),
            "领先同位置同英雄的平均水平"
        );
        assert_eq!(
            level_phrase(ScoreLevel::Even),
            "与同位置同英雄的平均水平持平"
        );
    }

    #[test]
    fn percentile_interpolates_and_clamps() {
        let d = [-0.8, -0.55, -0.35, -0.15, 0.0, 0.15, 0.3, 0.55, 0.85];
        assert!((percentile_of(0.0, &d) - 50.0).abs() < 0.005);
        assert!((percentile_of(-0.25, &d) - 35.0).abs() < 0.005);
        assert_eq!(percentile_of(-2.0, &d), 5.0);
        assert_eq!(percentile_of(2.0, &d), 95.0);
    }

    #[test]
    fn rank_text_rounds_to_five_and_picks_side() {
        for (p, s) in [
            (35.0, "后 35%"),
            (37.4, "后 35%"),
            (50.0, "前 50%"),
            (81.0, "前 20%"),
            (99.0, "前 5%"),
            (1.0, "后 5%"),
        ] {
            assert_eq!(rank_text(p), format!("大约处于同位置玩家的{s}"), "{p}");
        }
    }

    #[test]
    fn role_cn_maps_positions() {
        use TeamPosition::*;
        for (p, s) in [
            (Top, "上单"),
            (Jungle, "打野"),
            (Middle, "中单"),
            (Bottom, "下路（ADC）"),
            (Utility, "辅助"),
        ] {
            assert_eq!(role_cn(p, true), s);
        }
        assert_eq!(role_cn(Bottom, false), "无分路");
        assert_eq!(role_cn(Unknown, true), "分路未知");
    }

    #[test]
    fn death_summary_orders_and_tags() {
        let kinds = [
            K::Fight,
            K::Isolated,
            K::Collapse,
            K::Other,
            K::Isolated,
            K::Solo,
            K::Ganked,
            K::Collapse,
            K::Fight,
            K::Isolated,
            K::Other,
        ];
        assert_eq!(death_summary(Some(&kinds[..]), 11), "11 次阵亡：孤立被杀 3 次（自身问题）、被对位单杀 1 次（自身问题）、被对面打野/游走抓 1 次（部分责任）、队友先倒下后阵亡 2 次（情有可原）、团战中阵亡 2 次、其他 2 次");
        assert_eq!(
            death_summary(Some(&[K::Ganked][..]), 1),
            "1 次阵亡：被对面打野/游走抓 1 次（部分责任）"
        );
        assert_eq!(death_summary(None, 7), "阵亡 7 次（无时间线，无法细分）");
        assert_eq!(death_summary(Some(&[][..]), 0), "本局未阵亡");
    }

    fn metrics() -> TimelineMetricValues {
        TimelineMetricValues {
            gold_diff14: Some(-1209.4),
            xp_diff14: Some(-300.0),
            cs_diff14: Some(-39.0),
            death_cost_per_min: Some(0.5),
            lane_death_responsibility: Some(2.0),
            fight_absence_rate: Some(0.3),
            fight_first_death_rate: Some(0.1),
            objective_participation: Some(0.6),
            control_wards_per_min: Some(0.1),
            gank_kills: Some(3.0),
            roam_kills: Some(2.0),
            partner_absences: Some(1.0),
        }
    }

    fn player() -> StatPlayer {
        StatPlayer {
            participant_id: 4,
            deaths: 11,
            kill_participation: 48.5,
            csm: 7.23,
            gpm: 410.4,
            dpm: 812.6,
            damage: 24000,
            gold: 15000,
            ward_score: Some(30),
            objective_damage: Some(9000),
        }
    }

    const FIGHTS: [&[i64]; 3] = [&[1, 4], &[1, 2], &[4]];

    fn ctx(m: Option<&TimelineMetricValues>) -> StatContext<'_> {
        StatContext {
            player: player(),
            metrics: m,
            minutes: 30.0,
            fights: FIGHTS.to_vec(),
            deaths: Some(vec![K::Solo, K::Isolated, K::Fight]),
            has_lanes: true,
            partner_absences: None,
            position: None,
        }
    }

    #[test]
    fn part_stats_one_or_two_real_numbers_each() {
        let m = metrics();
        let c = ctx(Some(&m));
        assert_eq!(
            part_stats(SubScoreKey::Lane, &c),
            ["14 分钟对位经济落后 1209", "补刀落后 39"]
        );
        assert_eq!(
            part_stats(SubScoreKey::Teamfight, &c),
            ["参团率 48.5%", "3 场团战缺席 1 场"]
        );
        assert_eq!(
            part_stats(SubScoreKey::DeathQuality, &c),
            ["阵亡 11 次", "其中自身问题 2 次"]
        );
        assert_eq!(
            part_stats(SubScoreKey::Growth, &c),
            ["每分钟补刀 7.2", "每分钟经济 410"]
        );
        assert_eq!(
            part_stats(SubScoreKey::Resources, &c),
            ["己方大型野怪资源在场率 60%", "每分钟对建筑/野怪伤害 300"]
        );
        assert_eq!(
            part_stats(SubScoreKey::Vision, &c),
            ["每分钟视野得分 1", "插控制守卫 3 个"]
        );
    }

    #[test]
    fn part_stats_writes_partner_absences() {
        let m = metrics();
        let c = StatContext {
            partner_absences: Some(2),
            ..ctx(Some(&m))
        };
        assert_eq!(
            part_stats(SubScoreKey::DeathQuality, &c),
            [
                "阵亡 11 次",
                "其中自身问题 2 次",
                "下路搭档阵亡时不在身边 2 次"
            ]
        );
        let c = StatContext {
            partner_absences: Some(0),
            ..ctx(Some(&m))
        };
        assert_eq!(part_stats(SubScoreKey::DeathQuality, &c).len(), 2);
    }

    #[test]
    fn part_stats_duty_depends_on_position() {
        let m = metrics();
        let with = |p: TeamPosition, m: Option<&TimelineMetricValues>| {
            part_stats(
                SubScoreKey::Duty,
                &StatContext {
                    position: Some(p),
                    ..ctx(m)
                },
            )
        };
        assert_eq!(
            with(TeamPosition::Jungle, Some(&m)),
            ["对线期到线上参与击杀 3 次"]
        );
        assert_eq!(
            with(TeamPosition::Middle, Some(&m)),
            ["对线期离线参与击杀 2 次"]
        );
        assert_eq!(
            with(TeamPosition::Utility, Some(&m)),
            ["对线期离线参与击杀 2 次"]
        );
        assert!(with(TeamPosition::Top, Some(&m)).is_empty());
        assert!(with(TeamPosition::Jungle, None).is_empty());
    }

    #[test]
    fn part_stats_words_and_skips_missing() {
        let m = TimelineMetricValues {
            gold_diff14: Some(800.0),
            cs_diff14: Some(0.0),
            ..metrics()
        };
        let mut c = ctx(Some(&m));
        c.player.ward_score = None;
        c.player.objective_damage = None;
        assert_eq!(
            part_stats(SubScoreKey::Lane, &c),
            ["14 分钟对位经济领先 800", "补刀持平"]
        );
        assert_eq!(part_stats(SubScoreKey::Vision, &c), ["插控制守卫 3 个"]);
        let no_tl = StatContext {
            metrics: None,
            fights: vec![],
            deaths: None,
            ..c
        };
        assert!(part_stats(SubScoreKey::Lane, &no_tl).is_empty());
        assert_eq!(part_stats(SubScoreKey::Teamfight, &no_tl), ["参团率 48.5%"]);
        assert_eq!(
            part_stats(SubScoreKey::DeathQuality, &no_tl),
            ["阵亡 11 次"]
        );
        assert!(part_stats(SubScoreKey::Resources, &no_tl).is_empty());
    }

    #[test]
    fn part_stats_growth_without_lanes_uses_damage_per_gold() {
        let m = metrics();
        let c = StatContext {
            has_lanes: false,
            ..ctx(Some(&m))
        };
        assert_eq!(
            part_stats(SubScoreKey::Growth, &c),
            ["每分钟伤害 813", "伤害经济比 1.6"]
        );
    }
}
