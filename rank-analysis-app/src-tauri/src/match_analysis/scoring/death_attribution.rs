//! # 阵亡归责（TS `scoring/deathAttribution.ts`）
//!
//! 每次英雄阵亡判一个类型和本人责任系数。优先级自上而下取第一类：单杀 → 被抓（只在对线期 < 14 分钟判）→
//! 孤立阵亡 → 团战阵亡（队友未先崩）→ 队友先崩 → 其他（五类都不满足的兜底，按无时间线的保守值 0.8 计）。
//!
//! 类型定下后两步修正（2026-11-09 / 11-12）：
//! - 以少打多：所有类型按「人数差」衰减本人责任（敌方参与人数 − 我方在场人数 + 1，3 包 1 起）
//! - 搭档缺位：职责表里「该在身边」的搭档不在时分走一份责任，死者相应减责（目前只有对线期辅助 → 下路）
//!
//! 责任守恒：一次阵亡的责任池 = 类型系数 × 以少打多 × 位置系数，死者（relief）与缺位搭档（1 − relief）只在池内分配；
//! 池外衰减掉的部分记在「对面打得好」上。责任是唯一的扣分货币，只经 [`blame_of`] 进死亡质量与对线期阵亡责任。
//!
//! 后果（第 3 层）：1 + 死后 60 秒己方丢失的资源 / 建筑数 + 送出终结赏金 / 300；以少打多（人数差下标 ≥3）
//! 且己方同窗口换到资源 / 建筑时，丢失数改为「丢的 − 换到的」净值（不低于 0）并标记 `traded`。
//!
//! TS 用对象身份 `Set<Kill>` 判断一次击杀是否属于某场团战，Rust 用 `fight::Kill::event_index`（事件下标）代替。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::lcu::api::timeline::SlimEvent;
use crate::match_analysis::js::{js_hypot, js_round};
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::timeline::death::{
    gains_after_death, losses_after_death, nearest_ally_distance,
};
use crate::match_analysis::timeline::fight::cluster_fights;
use crate::match_analysis::timeline::geometry::{dist, position_at};
use crate::match_analysis::timeline::labels::{side_label, zone_of};
use crate::match_analysis::timeline::lane::lane_opponent;
use crate::match_analysis::timeline::{CardInput, RosterPlayer};

/// 阵亡类型（TS `DeathKind`），序列化为小写
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum DeathKind {
    Solo,
    Isolated,
    Ganked,
    Fight,
    Collapse,
    Other,
}

impl DeathKind {
    /// 本人责任系数（TS `RESPONSIBILITY`；`Other` 为兜底）
    pub fn responsibility(self) -> f64 {
        match self {
            DeathKind::Solo => 1.0,
            DeathKind::Isolated => 1.0,
            DeathKind::Ganked => 0.5,
            DeathKind::Fight => 0.6,
            DeathKind::Collapse => 0.3,
            DeathKind::Other => 0.8,
        }
    }

    /// 类型中文名（TS `DEATH_KIND_CN`，喂模型的死亡归责明细用）
    pub fn cn(self) -> &'static str {
        match self {
            DeathKind::Solo => "单杀",
            DeathKind::Isolated => "孤立阵亡",
            DeathKind::Ganked => "被抓",
            DeathKind::Fight => "团战阵亡",
            DeathKind::Collapse => "队友先崩",
            DeathKind::Other => "其他阵亡",
        }
    }
}

/// 无时间线时每次阵亡的保守责任
pub const NO_TIMELINE_RESPONSIBILITY: f64 = 0.8;
/// 对线期上限（毫秒）
pub const LANE_PHASE_MS: i64 = 14 * 60000;
/// 孤立：最近队友距离阈值（码）
const ISOLATED_DISTANCE: f64 = 2000.0;
/// 队友先崩：统计窗口（毫秒）
const COLLAPSE_WINDOW_MS: i64 = 30000;
/// 队友先崩：最少先倒队友数
const COLLAPSE_MIN_TEAMMATES: usize = 2;
/// 队友先崩：只计死在本人阵亡地点此距离（码）内的队友
const COLLAPSE_DISTANCE: f64 = 3000.0;
/// 终结赏金折算为「资源」的单位
const SHUTDOWN_UNIT: f64 = 300.0;

/// 会游走抓人的位置（TS `ROAMERS`：对面打野 / 中单 / 辅助参与）
fn is_roamer(p: TeamPosition) -> bool {
    matches!(
        p,
        TeamPosition::Jungle | TeamPosition::Middle | TeamPosition::Utility
    )
}

/// 以少打多的本人责任系数，下标 = 人数差 + 1 = 敌方参与人数 − 我方在场人数 + 1；超出表长取最后一项。
/// 4 包 1 → 4（0.6），4 包 2 → 3（0.75），人数相当 → ≤2 不衰减；不降到 0：被包也有站位、视野、带线时机的问题
pub const OUTNUMBERED_FACTOR: [f64; 6] = [1.0, 1.0, 1.0, 0.75, 0.6, 0.5];
/// 我方在场：死者阵亡前后此时间窗（毫秒）内有交互（阵亡 / 击杀 / 助攻）的队友才算
const ALLY_PRESENT_WINDOW_MS: i64 = 30000;
/// 我方在场：交互地点离阵亡地点不超过此距离（码）
const ALLY_PRESENT_DISTANCE: f64 = 3000.0;

/// 搭档职责（TS `PartnerDuty`）：对线期 `ward` 位置阵亡时，`guardian` 位置的队友不在身边就分担一份责任
///
/// - `min_enemies`: 至少几名敌人参与击杀才追责（对面单杀不该怪搭档）
/// - `relief`: 死者在责任池里保留的比例；搭档分走其余 1 − relief
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartnerDuty {
    pub guardian: TeamPosition,
    pub ward: TeamPosition,
    pub min_enemies: i64,
    pub relief: f64,
}

/// 职责表（TS `LANE_PARTNER_DUTIES`）：只放「保护对方是本职」的组合；中野游走是本职，不进表
pub static LANE_PARTNER_DUTIES: [PartnerDuty; 1] = [PartnerDuty {
    guardian: TeamPosition::Utility,
    ward: TeamPosition::Bottom,
    min_enemies: 2,
    relief: 0.7,
}];
/// 搭档离阵亡地点超过此距离（码，帧插值约值）算不在身边；比孤立阈值宽，帧位置误差大
pub const PARTNER_ABSENT_DISTANCE: f64 = 3000.0;

/// 按位置的本人阵亡责任系数（TS `ROLE_DEATH_FACTOR`，2026-11-09 用户要求辅助阵亡减责）；表外位置为 `None`（按 1 计）。
/// 只折算本人阵亡、不折算缺位分担；被对位单杀仍算自身问题，不打折
pub fn role_death_factor(p: TeamPosition) -> Option<f64> {
    match p {
        TeamPosition::Utility => Some(0.8),
        _ => None,
    }
}

/// 牵制换资源：人数差下标至少多少才算「拖住了多人」，与以少打多衰减起点一致（TS `TRADE_MIN_GAP`）
pub const TRADE_MIN_GAP: i64 = 3;

/// 缺位搭档及其分担的责任（与死者 `responsibility` 之和 = 责任池）
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AbsentPartner {
    pub participant_id: i64,
    pub share: f64,
}

/// 单次阵亡的归责结果（TS `AttributedDeath`）
///
/// - `responsibility`: 死者本人责任（已含以少打多与搭档缺位的修正，两位小数）
/// - `enemies`: 参与击杀的敌方英雄数（击杀者 + 助攻，去重；塔 / 小兵终结时只算助攻）
/// - `allies`: 我方在场人数（含死者本人）
/// - `absent_partner`: 该在身边却不在的搭档；无则 `None`（JSON 省略，同 TS）
/// - `consequence`: 后果（见模块文档）
/// - `traded`: 以少打多且死后 60 秒内己方换到了资源 / 建筑时为 `Some(true)`，否则 `None`（JSON 省略）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AttributedDeath {
    pub victim_id: i64,
    pub timestamp: i64,
    pub kind: DeathKind,
    pub responsibility: f64,
    pub enemies: i64,
    pub allies: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent_partner: Option<AbsentPartner>,
    pub consequence: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traded: Option<bool>,
}

/// 某玩家为一次阵亡承担的责任（TS `blameOf`）：死者取本人责任，缺位搭档取分担，无关者为 0
pub fn blame_of(d: &AttributedDeath, participant_id: i64) -> f64 {
    if d.victim_id == participant_id {
        return d.responsibility;
    }
    match d.absent_partner {
        Some(a) if a.participant_id == participant_id => a.share,
        _ => 0.0,
    }
}

/// 两位小数（TS `round2`：`Math.round(v * 100) / 100`）
fn round2(v: f64) -> f64 {
    js_round(v * 100.0) / 100.0
}

/// 下路与辅助同属一条线（TS `laneGroup`）
fn lane_group(p: TeamPosition) -> TeamPosition {
    match p {
        TeamPosition::Bottom | TeamPosition::Utility => TeamPosition::Bottom,
        other => other,
    }
}

/// 某地点是否在该玩家的分路区域（TS `inOwnLaneArea`，打野 = 己方野区）；死亡归责与游走指标共用
pub fn in_own_lane_area(victim: &RosterPlayer, x: f64, y: f64, map_id: i64) -> bool {
    let zone = zone_of(x, y, map_id);
    match victim.team_position {
        TeamPosition::Top => zone.starts_with("上路"),
        TeamPosition::Middle => zone.starts_with("中路"),
        TeamPosition::Bottom | TeamPosition::Utility => zone.starts_with("下路"),
        TeamPosition::Jungle => {
            zone.starts_with(side_label(victim.team_id)) && zone.ends_with("野区")
        }
        TeamPosition::Unknown => false,
    }
}

/// 一次英雄击杀的取值视图（TS `Kill`）；`event_index` 是它在 `tl.events` 里的下标
struct KillView<'a> {
    event_index: usize,
    timestamp: i64,
    killer_id: i64,
    victim_id: i64,
    assisting: &'a [i64],
    x: i64,
    y: i64,
    shutdown_bounty: i64,
}

impl KillView<'_> {
    /// TS `[killerId, ...assisting]`
    fn participants(&self) -> impl Iterator<Item = &i64> + '_ {
        std::iter::once(&self.killer_id).chain(self.assisting.iter())
    }
}

/// 时间线里全部 `CHAMPION_KILL`，按事件顺序
fn champion_kills(events: &[SlimEvent]) -> Vec<KillView<'_>> {
    events
        .iter()
        .enumerate()
        .filter_map(|(event_index, e)| match e {
            SlimEvent::ChampionKill {
                timestamp,
                killer_id,
                victim_id,
                assisting,
                x,
                y,
                shutdown_bounty,
                ..
            } => Some(KillView {
                event_index,
                timestamp: *timestamp,
                killer_id: *killer_id,
                victim_id: *victim_id,
                assisting,
                x: *x,
                y: *y,
                shutdown_bounty: *shutdown_bounty,
            }),
            _ => None,
        })
        .collect()
}

/// 阵亡前 30 秒内（含同一时刻）、死在 (x, y) 附近 3000 码内的不同队友数（TS `teammatesDown`）
fn teammates_down(
    kills: &[KillView<'_>],
    victim: &RosterPlayer,
    team: &HashMap<i64, i64>,
    ms: i64,
    x: i64,
    y: i64,
) -> usize {
    let mut down: HashSet<i64> = HashSet::new();
    for k in kills {
        if k.victim_id == victim.participant_id || team.get(&k.victim_id) != Some(&victim.team_id) {
            continue;
        }
        if k.timestamp < ms - COLLAPSE_WINDOW_MS || k.timestamp > ms {
            continue;
        }
        if js_hypot((k.x - x) as f64, (k.y - y) as f64) <= COLLAPSE_DISTANCE {
            down.insert(k.victim_id);
        }
    }
    down.len()
}

/// `attribute_deaths` 的整局上下文（TS 各闭包共享的局部变量）
struct Ctx<'a> {
    input: &'a CardInput,
    by_id: HashMap<i64, &'a RosterPlayer>,
    team: HashMap<i64, i64>,
    kills: Vec<KillView<'a>>,
    in_fight: HashSet<usize>,
}

impl Ctx<'_> {
    /// 阵亡类型（TS `classify`）
    fn classify(&self, e: &KillView<'_>, victim: &RosterPlayer) -> DeathKind {
        let (tl, roster) = (&self.input.tl, &self.input.roster);
        let (has_lanes, map_id) = (self.input.has_lanes, self.input.map_id);
        let opp = if has_lanes {
            lane_opponent(roster, victim.participant_id)
        } else {
            None
        };
        if opp.is_some_and(|o| e.killer_id == o.participant_id) && e.assisting.is_empty() {
            return DeathKind::Solo;
        }
        if has_lanes
            && e.timestamp < LANE_PHASE_MS
            && in_own_lane_area(victim, e.x as f64, e.y as f64, map_id)
        {
            let ganker = e.participants().any(|id| {
                self.by_id.get(id).is_some_and(|r| {
                    r.team_id != victim.team_id
                        && is_roamer(r.team_position)
                        && lane_group(r.team_position) != lane_group(victim.team_position)
                })
            });
            if ganker {
                return DeathKind::Ganked;
            }
        }
        let nearest = nearest_ally_distance(tl, roster, victim, e.x, e.y, e.timestamp);
        if nearest.is_some_and(|n| n > ISOLATED_DISTANCE) {
            return DeathKind::Isolated;
        }
        let collapsed = teammates_down(&self.kills, victim, &self.team, e.timestamp, e.x, e.y)
            >= COLLAPSE_MIN_TEAMMATES;
        if self.in_fight.contains(&e.event_index) && !collapsed {
            return DeathKind::Fight;
        }
        if collapsed {
            return DeathKind::Collapse;
        }
        DeathKind::Other
    }

    /// 参与击杀的敌方英雄数（TS `enemyCount`：去重；killerId 0 = 塔 / 小兵，不在名册，不算人）
    fn enemy_count(&self, e: &KillView<'_>, victim: &RosterPlayer) -> i64 {
        let ids: HashSet<i64> = e
            .participants()
            .copied()
            .filter(|id| {
                self.by_id
                    .get(id)
                    .is_some_and(|r| r.team_id != victim.team_id)
            })
            .collect();
        ids.len() as i64
    }

    /// 我方在场人数（TS `alliesPresent`，含死者）：前后 30 秒、3000 码内阵亡或拿到击杀 / 助攻的队友。
    /// 只认带精确坐标的事件，不用 60 秒一帧的插值；没打出交互的队友不计——宁可少算人数，不多减责
    fn allies_present(&self, e: &KillView<'_>, victim: &RosterPlayer) -> i64 {
        let mut present: HashSet<i64> = HashSet::from([victim.participant_id]);
        for k in &self.kills {
            if (k.timestamp - e.timestamp).abs() > ALLY_PRESENT_WINDOW_MS {
                continue;
            }
            if js_hypot((k.x - e.x) as f64, (k.y - e.y) as f64) > ALLY_PRESENT_DISTANCE {
                continue;
            }
            for id in std::iter::once(&k.victim_id).chain(k.participants()) {
                if self
                    .by_id
                    .get(id)
                    .is_some_and(|r| r.team_id == victim.team_id)
                {
                    present.insert(*id);
                }
            }
        }
        present.len() as i64
    }

    /// 职责表命中且搭档不在身边时，返回该职责与搭档（TS `absentGuardian`）
    fn absent_guardian(
        &self,
        e: &KillView<'_>,
        victim: &RosterPlayer,
        enemies: i64,
    ) -> Option<(&'static PartnerDuty, &RosterPlayer)> {
        let (tl, roster) = (&self.input.tl, &self.input.roster);
        if !self.input.has_lanes
            || e.timestamp >= LANE_PHASE_MS
            || !in_own_lane_area(victim, e.x as f64, e.y as f64, self.input.map_id)
        {
            return None;
        }
        for duty in &LANE_PARTNER_DUTIES {
            if victim.team_position != duty.ward || enemies < duty.min_enemies {
                continue;
            }
            let Some(guardian) = roster
                .iter()
                .find(|r| r.team_id == victim.team_id && r.team_position == duty.guardian)
            else {
                continue;
            };
            // 搭档在前后 30 秒内也阵亡：多半是一起打输了，不是游走缺位；那次阵亡已按他本人记过责任
            let guardian_died_nearby = self.kills.iter().any(|k| {
                k.victim_id == guardian.participant_id
                    && (k.timestamp - e.timestamp).abs() <= COLLAPSE_WINDOW_MS
            });
            if guardian_died_nearby {
                continue;
            }
            let far = position_at(tl, guardian.participant_id, e.timestamp)
                .is_some_and(|p| dist(p.x, p.y, e.x as f64, e.y as f64) > PARTNER_ABSENT_DISTANCE);
            if far {
                return Some((duty, guardian));
            }
        }
        None
    }
}

/// 为时间线里每次（名册内玩家的）阵亡归责（TS `attributeDeaths`），按事件时间顺序。
///
/// `input` 为卡片提取器同款输入（participantId 已 remap 为 LCU 编号）；名册外的死者（含 victimId 0）不产出
pub fn attribute_deaths(input: &CardInput) -> Vec<AttributedDeath> {
    let tl = &input.tl;
    // TS `new Map(roster.map(...))`：pid 重复时后者覆盖
    let ctx = Ctx {
        input,
        by_id: input.roster.iter().map(|r| (r.participant_id, r)).collect(),
        team: input
            .roster
            .iter()
            .map(|r| (r.participant_id, r.team_id))
            .collect(),
        kills: champion_kills(&tl.events),
        in_fight: cluster_fights(input)
            .iter()
            .flat_map(|f| f.kills.iter().map(|k| k.event_index))
            .collect(),
    };

    let mut out = Vec::new();
    for e in &ctx.kills {
        let Some(victim) = ctx.by_id.get(&e.victim_id).copied() else {
            continue;
        };
        let kind = ctx.classify(e, victim);
        let enemies = ctx.enemy_count(e, victim);
        // 责任池：类型 × 以少打多 × 位置系数；搭档缺位只在池内分配，死者 + 搭档 = 池
        let mut pool = kind.responsibility();
        let allies = ctx.allies_present(e, victim);
        let gap = (enemies - allies + 1).max(0);
        pool *= OUTNUMBERED_FACTOR[(gap as usize).min(OUTNUMBERED_FACTOR.len() - 1)];
        if input.has_lanes && kind != DeathKind::Solo {
            pool *= role_death_factor(victim.team_position).unwrap_or(1.0);
        }
        pool = round2(pool);
        let absent = ctx.absent_guardian(e, victim, enemies);
        let responsibility = match absent {
            Some((duty, _)) => round2(pool * duty.relief),
            None => pool,
        };
        let losses = losses_after_death(tl, victim.team_id, e.timestamp).len() as f64;
        let gains = if gap >= TRADE_MIN_GAP {
            gains_after_death(tl, victim.team_id, e.timestamp) as f64
        } else {
            0.0
        };
        let traded = gains > 0.0;
        out.push(AttributedDeath {
            victim_id: e.victim_id,
            timestamp: e.timestamp,
            kind,
            responsibility,
            enemies,
            allies,
            absent_partner: absent.map(|(_, guardian)| AbsentPartner {
                participant_id: guardian.participant_id,
                share: round2(pool - responsibility),
            }),
            consequence: 1.0 + (losses - gains).max(0.0) + e.shutdown_bounty as f64 / SHUTDOWN_UNIT,
            traded: traded.then_some(true),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::{SlimEvent, SlimFrame, SlimPlayerFrame};
    use crate::match_analysis::scoring::test_helpers::assert_close;
    use crate::match_analysis::timeline::test_helpers::{at, frame, input, timeline};

    const MIN: i64 = 60000;

    fn kill_sb(
        timestamp: i64,
        victim_id: i64,
        killer_id: i64,
        assisting: &[i64],
        x: i64,
        y: i64,
        shutdown_bounty: i64,
    ) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting: assisting.to_vec(),
            x,
            y,
            bounty: 300,
            shutdown_bounty,
            damage_received: vec![],
        }
    }

    /// TS `kill(timestamp, victimId, killerId, assisting, x, y)`（终结赏金默认 0）
    fn kill(
        timestamp: i64,
        victim_id: i64,
        killer_id: i64,
        assisting: &[i64],
        x: i64,
        y: i64,
    ) -> SlimEvent {
        kill_sb(timestamp, victim_id, killer_id, assisting, x, y, 0)
    }

    fn elite(
        timestamp: i64,
        killer_id: i64,
        killer_team_id: i64,
        monster_type: &str,
        x: i64,
        y: i64,
    ) -> SlimEvent {
        SlimEvent::EliteMonsterKill {
            timestamp,
            killer_id,
            killer_team_id,
            monster_type: monster_type.to_string(),
            monster_sub_type: String::new(),
            x,
            y,
        }
    }

    /// 外塔被推（`team_id` = 被推建筑所属队伍）
    fn tower(timestamp: i64, killer_id: i64, team_id: i64, lane_type: &str) -> SlimEvent {
        SlimEvent::BuildingKill {
            timestamp,
            killer_id,
            team_id,
            building_type: "TOWER_BUILDING".to_string(),
            tower_type: "OUTER_TURRET".to_string(),
            lane_type: lane_type.to_string(),
        }
    }

    fn deaths_of(frames: Vec<SlimFrame>, events: Vec<SlimEvent>) -> Vec<AttributedDeath> {
        attribute_deaths(&input(timeline(frames, events)))
    }

    /// 蓝方 1-5 全站在 (7000, 7000)
    fn near() -> Vec<SlimPlayerFrame> {
        (1..=5).map(|id| at(id, 7000, 7000)).collect()
    }

    // ═════ attributeDeaths ═════
    #[test]
    fn should_attribute_unassisted_lane_opponent_kill_as_solo() {
        let out = deaths_of(vec![], vec![kill(5 * MIN, 1, 6, &[], 1000, 10000)]);
        assert_eq!(
            out,
            vec![AttributedDeath {
                victim_id: 1,
                timestamp: 5 * MIN,
                kind: DeathKind::Solo,
                responsibility: 1.0,
                enemies: 1,
                allies: 1,
                absent_partner: None,
                consequence: 1.0,
                traded: None,
            }]
        );
    }

    #[test]
    fn should_add_losses_and_shutdown_to_consequence() {
        let out = deaths_of(
            vec![],
            vec![
                kill_sb(5 * MIN, 1, 6, &[], 1000, 10000, 450),
                elite(5 * MIN + 20000, 7, 200, "DRAGON", 9866, 4414),
                tower(5 * MIN + 40000, 6, 100, "TOP_LANE"),
            ],
        );
        assert_close(out[0].consequence, 4.5, 2);
    }

    #[test]
    fn should_mark_isolated_when_nearest_ally_beyond_2000() {
        let out = deaths_of(
            vec![frame(19 * MIN, vec![]), frame(21 * MIN, vec![])],
            vec![kill(20 * MIN, 3, 7, &[8], 7000, 7000)],
        );
        assert_eq!(out[0].kind, DeathKind::Isolated);
        assert_eq!(out[0].responsibility, 1.0);
    }

    #[test]
    fn should_mark_ganked_when_enemy_jungler_joins_in_own_lane() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(2, 1500, 10000)])],
            vec![kill(6 * MIN, 1, 7, &[6], 1000, 10000)],
        );
        assert_eq!(out[0].kind, DeathKind::Ganked);
        assert_eq!(out[0].responsibility, 0.5);
    }

    #[test]
    fn should_mark_other_when_same_gank_happens_outside_own_lane() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(2, 7500, 7000)])],
            vec![kill(6 * MIN, 1, 7, &[6], 7000, 7000)],
        );
        assert_eq!(out[0].kind, DeathKind::Other);
        assert_eq!(out[0].responsibility, 0.8);
    }

    #[test]
    fn should_not_mark_bot_2v2_by_enemy_adc_and_support_as_ganked() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 12500, 2000)])],
            vec![kill(6 * MIN, 4, 9, &[10], 12000, 2000)],
        );
        assert_eq!(out[0].kind, DeathKind::Other);
    }

    #[test]
    fn should_mark_fight_then_collapse_after_two_teammates_fall() {
        let out = deaths_of(
            vec![frame(20 * MIN, near()), frame(21 * MIN, near())],
            vec![
                kill(20 * MIN, 1, 8, &[], 7000, 7000),
                kill(20 * MIN + 5000, 2, 6, &[], 7000, 7000),
                kill(20 * MIN + 10000, 3, 7, &[], 7000, 7000),
            ],
        );
        assert_eq!(
            out.iter().map(|d| d.kind).collect::<Vec<_>>(),
            vec![DeathKind::Fight, DeathKind::Fight, DeathKind::Collapse]
        );
        assert_eq!(
            out.iter().map(|d| d.responsibility).collect::<Vec<_>>(),
            vec![0.6, 0.6, 0.3]
        );
    }

    #[test]
    fn should_skip_solo_and_ganked_without_lanes() {
        let mut i = input(timeline(
            vec![frame(6 * MIN, vec![at(2, 1500, 10000)])],
            vec![kill(6 * MIN, 1, 6, &[], 1000, 10000)],
        ));
        i.has_lanes = false;
        assert_eq!(attribute_deaths(&i)[0].kind, DeathKind::Other);
    }

    #[test]
    fn should_prefer_ganked_over_isolated_for_top() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![])],
            vec![kill(6 * MIN, 1, 7, &[6], 1000, 10000)],
        );
        assert_eq!(out[0].kind, DeathKind::Ganked);
        assert_eq!(out[0].responsibility, 0.5);
    }

    #[test]
    fn should_keep_solo_for_isolated_top() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![])],
            vec![kill(6 * MIN, 1, 6, &[], 1000, 10000)],
        );
        assert_eq!(out[0].kind, DeathKind::Solo);
    }

    #[test]
    fn should_mark_isolated_mid_killed_by_enemy_top() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![])],
            vec![kill(6 * MIN, 3, 6, &[], 7000, 7000)],
        );
        assert_eq!(out[0].kind, DeathKind::Isolated);
    }

    // ═════ 队友先崩要求队友死在附近 ═════
    /// 两名队友 25 秒前死在 (x, y)，3 号随后死在 (7000, 7000)：返回 3 号的类型
    fn last_kind(x: i64, y: i64) -> DeathKind {
        let frames = vec![
            frame(19 * MIN, near()),
            frame(20 * MIN, near()),
            frame(21 * MIN, near()),
        ];
        deaths_of(
            frames,
            vec![
                kill(20 * MIN - 25000, 1, 8, &[], x, y),
                kill(20 * MIN - 25000, 2, 8, &[], x, y),
                kill(20 * MIN, 3, 7, &[], 7000, 7000),
            ],
        )[2]
        .kind
    }

    #[test]
    fn should_not_collapse_when_teammates_died_far_away() {
        assert_ne!(last_kind(1000, 10000), DeathKind::Collapse);
    }

    #[test]
    fn should_collapse_when_teammates_died_nearby() {
        assert_eq!(last_kind(8500, 8500), DeathKind::Collapse);
    }

    // ═════ 以少打多 ═════
    #[test]
    fn should_scale_ganked_by_three_enemies_without_blaming_present_support() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 12300, 2200)])],
            vec![kill(6 * MIN, 4, 9, &[10, 7], 12000, 2000)],
        );
        assert_eq!(out[0].kind, DeathKind::Ganked);
        assert_eq!(out[0].enemies, 3);
        assert_eq!(out[0].responsibility, 0.38);
        assert_eq!(out[0].absent_partner, None);
    }

    #[test]
    fn should_scale_late_4v1_isolated_to_point_six() {
        let out = deaths_of(
            vec![frame(19 * MIN, vec![]), frame(21 * MIN, vec![])],
            vec![kill(20 * MIN, 1, 6, &[7, 8, 9], 1000, 10000)],
        );
        assert_eq!(out[0].kind, DeathKind::Isolated);
        assert_eq!(out[0].enemies, 4);
        assert_eq!(out[0].responsibility, 0.6);
    }

    /// 5 打 1：gap = 5 - 1 + 1 = 5，落在系数表最后一项（0.5），不越界
    #[test]
    fn should_scale_5v1_to_floor_factor_of_half() {
        let out = deaths_of(
            vec![frame(19 * MIN, vec![]), frame(21 * MIN, vec![])],
            vec![kill(20 * MIN, 1, 6, &[7, 8, 9, 10], 1000, 10000)],
        );
        assert_eq!(out[0].kind, DeathKind::Isolated);
        assert_eq!((out[0].enemies, out[0].allies), (5, 1));
        assert_eq!(out[0].responsibility, 0.5);
        assert_eq!(
            OUTNUMBERED_FACTOR[OUTNUMBERED_FACTOR.len() - 1],
            out[0].responsibility
        );
    }

    /// 打野的分路区域 = 己方野区：蓝方打野在蓝方野区被敌方中单抓 = Ganked；在红方野区被杀不算
    #[test]
    fn should_use_own_jungle_as_lane_area_for_jungler() {
        let own = deaths_of(
            vec![frame(6 * MIN, vec![])],
            vec![kill(6 * MIN, 2, 8, &[], 3500, 7000)],
        );
        assert_eq!(own[0].kind, DeathKind::Ganked);
        let enemy_jungle = deaths_of(
            vec![frame(6 * MIN, vec![])],
            vec![kill(6 * MIN, 2, 8, &[], 10000, 7000)],
        );
        assert_ne!(enemy_jungle[0].kind, DeathKind::Ganked);
        let r = crate::match_analysis::timeline::test_helpers::roster();
        let jg = r.iter().find(|p| p.participant_id == 2).unwrap();
        assert!(in_own_lane_area(jg, 3500.0, 7000.0, 11));
        assert!(!in_own_lane_area(jg, 10000.0, 7000.0, 11));
    }

    #[test]
    fn should_not_count_tower_as_enemy() {
        let out = deaths_of(
            vec![frame(19 * MIN, vec![]), frame(21 * MIN, vec![])],
            vec![kill(20 * MIN, 1, 0, &[6, 7, 8], 1000, 10000)],
        );
        assert_eq!(out[0].enemies, 3);
    }

    #[test]
    fn should_not_scale_even_4v3_fight() {
        let out = deaths_of(
            vec![frame(20 * MIN, near()), frame(21 * MIN, near())],
            vec![
                kill(20 * MIN, 1, 8, &[6, 7, 9], 7000, 7000),
                kill(20 * MIN + 5000, 2, 6, &[7], 7000, 7000),
                kill(20 * MIN + 10000, 3, 7, &[], 7000, 7000),
            ],
        );
        assert_eq!(out[0].kind, DeathKind::Fight);
        assert_eq!((out[0].enemies, out[0].allies), (4, 3));
        assert_eq!(out[0].responsibility, 0.6);
    }

    /// 后期 4 包 2（AD + 辅助被抓）的帧与两次阵亡
    fn four_on_two() -> (Vec<SlimFrame>, Vec<SlimEvent>) {
        let pos = vec![at(4, 7000, 7000), at(5, 7200, 7000)];
        (
            vec![frame(19 * MIN, pos.clone()), frame(21 * MIN, pos)],
            vec![
                kill(20 * MIN, 4, 6, &[7, 8, 9], 7000, 7000),
                kill(20 * MIN + 3000, 5, 7, &[6, 8, 9], 7200, 7000),
            ],
        )
    }

    #[test]
    fn should_scale_4v2_by_gap_of_two() {
        let (frames, lost) = four_on_two();
        let out = deaths_of(frames, lost);
        assert_eq!((out[0].enemies, out[0].allies), (4, 2));
        assert_close(out[0].responsibility, 0.8 * 0.75, 2);
    }

    #[test]
    fn should_not_blame_more_after_trading_into_fight() {
        let (frames, lost) = four_on_two();
        let no_trade = deaths_of(frames.clone(), lost.clone());
        let mut events = lost;
        events.push(kill(20 * MIN + 1500, 9, 4, &[5], 7100, 7000));
        let traded = deaths_of(frames, events);
        let ad_no = no_trade.iter().find(|d| d.victim_id == 4).unwrap();
        let ad_traded = traded.iter().find(|d| d.victim_id == 4).unwrap();
        assert_eq!(ad_traded.kind, DeathKind::Fight);
        assert_eq!(ad_traded.allies, 2);
        assert!(ad_traded.responsibility <= ad_no.responsibility);
    }

    // ═════ 搭档缺位 ═════
    #[test]
    fn should_share_blame_with_absent_support() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 7000, 7000)])],
            vec![kill(6 * MIN, 4, 9, &[10], 12000, 2000)],
        );
        assert_eq!(out[0].kind, DeathKind::Isolated);
        assert_eq!(out[0].enemies, 2);
        assert_eq!(out[0].responsibility, 0.7);
        assert_eq!(
            out[0].absent_partner,
            Some(AbsentPartner {
                participant_id: 5,
                share: 0.3
            })
        );
    }

    #[test]
    fn should_not_blame_support_standing_next_to_adc() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 12500, 2000)])],
            vec![kill(6 * MIN, 4, 9, &[10], 12000, 2000)],
        );
        assert_eq!(out[0].absent_partner, None);
    }

    #[test]
    fn should_not_blame_support_who_died_first() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 7000, 7000)])],
            vec![
                kill(6 * MIN - 10000, 5, 10, &[9], 12000, 2000),
                kill(6 * MIN, 4, 9, &[10], 12000, 2000),
            ],
        );
        assert_eq!(out[1].absent_partner, None);
    }

    #[test]
    fn should_not_blame_support_who_died_right_after() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 7000, 7000)])],
            vec![
                kill(6 * MIN, 4, 9, &[10], 12000, 2000),
                kill(6 * MIN + 5000, 5, 10, &[9], 12000, 2000),
            ],
        );
        assert_eq!(out[0].absent_partner, None);
    }

    #[test]
    fn should_conserve_blame_pool_when_ganked() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 7000, 7000)])],
            vec![kill(6 * MIN, 4, 7, &[9], 12000, 2000)],
        );
        assert_eq!(out[0].kind, DeathKind::Ganked);
        assert_eq!(out[0].responsibility, 0.35);
        assert_eq!(
            out[0].absent_partner,
            Some(AbsentPartner {
                participant_id: 5,
                share: 0.15
            })
        );
        assert_close(blame_of(&out[0], 4) + blame_of(&out[0], 5), 0.5, 2);
    }

    #[test]
    fn should_not_blame_support_for_solo_kill() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 7000, 7000)])],
            vec![kill(6 * MIN, 4, 9, &[], 12000, 2000)],
        );
        assert_eq!(out[0].kind, DeathKind::Solo);
        assert_eq!(out[0].responsibility, 1.0);
        assert_eq!(out[0].absent_partner, None);
    }

    #[test]
    fn should_not_blame_support_after_lane_phase() {
        let out = deaths_of(
            vec![
                frame(19 * MIN, vec![at(5, 7000, 7000)]),
                frame(21 * MIN, vec![]),
            ],
            vec![kill(20 * MIN, 4, 9, &[10], 12000, 2000)],
        );
        assert_eq!(out[0].absent_partner, None);
    }

    #[test]
    fn should_not_blame_support_when_mid_dies() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 12500, 2000)])],
            vec![kill(6 * MIN, 3, 8, &[7], 7000, 7000)],
        );
        assert_eq!(out[0].absent_partner, None);
    }

    #[test]
    fn should_split_blame_between_victim_partner_and_bystander() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 7000, 7000)])],
            vec![kill(6 * MIN, 4, 9, &[10], 12000, 2000)],
        );
        let d = &out[0];
        assert_eq!(
            [blame_of(d, 4), blame_of(d, 5), blame_of(d, 3)],
            [0.7, 0.3, 0.0]
        );
    }

    // ═════ 辅助本人阵亡减责（× 0.8） ═════
    #[test]
    fn should_discount_support_own_death() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(4, 12300, 2200)])],
            vec![kill(6 * MIN, 5, 9, &[10], 12000, 2000)],
        );
        assert_eq!(out[0].kind, DeathKind::Other);
        assert_eq!(out[0].responsibility, 0.64);
    }

    #[test]
    fn should_keep_full_blame_for_support_solo_killed() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(4, 12300, 2200)])],
            vec![kill(6 * MIN, 5, 10, &[], 12000, 2000)],
        );
        assert_eq!(out[0].kind, DeathKind::Solo);
        assert_eq!(out[0].responsibility, 1.0);
    }

    #[test]
    fn should_skip_victims_outside_roster() {
        assert!(deaths_of(vec![], vec![kill(5 * MIN, 0, 6, &[], 0, 0)]).is_empty());
    }

    // ═════ 牵制换资源（第 3 层） ═════
    const T: i64 = 20 * MIN;

    fn baron() -> SlimEvent {
        elite(T + 30000, 2, 100, "BARON_NASHOR", 5007, 10471)
    }

    fn bot_tower() -> SlimEvent {
        tower(T + 40000, 6, 100, "BOT_LANE")
    }

    #[test]
    fn should_net_consequence_when_trading_baron_for_tower() {
        let out = deaths_of(
            vec![],
            vec![kill(T, 4, 6, &[7, 8], 13000, 2000), baron(), bot_tower()],
        );
        assert_eq!(out[0].enemies, 3);
        assert_eq!(out[0].traded, Some(true));
        assert_eq!(out[0].consequence, 1.0);
    }

    #[test]
    fn should_floor_net_consequence_at_zero() {
        let out = deaths_of(vec![], vec![kill(T, 4, 6, &[7, 8], 13000, 2000), baron()]);
        assert_eq!(out[0].consequence, 1.0);
        assert_eq!(out[0].traded, Some(true));
    }

    #[test]
    fn should_not_mark_traded_when_numbers_are_even() {
        let out = deaths_of(
            vec![],
            vec![
                kill(T - 10000, 6, 1, &[2], 13000, 2500),
                kill(T, 4, 6, &[7, 8], 13000, 2000),
                baron(),
                bot_tower(),
            ],
        );
        let x = out.iter().find(|d| d.victim_id == 4).unwrap();
        assert_eq!((x.enemies, x.allies), (3, 3));
        assert_eq!(x.traded, None);
        assert_eq!(x.consequence, 2.0);
    }

    #[test]
    fn should_not_mark_traded_with_two_enemies() {
        let out = deaths_of(
            vec![],
            vec![kill(T, 4, 6, &[7], 13000, 2000), baron(), bot_tower()],
        );
        assert_eq!(out[0].traded, None);
        assert_eq!(out[0].consequence, 2.0);
    }

    #[test]
    fn should_not_mark_traded_without_gains() {
        let out = deaths_of(
            vec![],
            vec![kill(T, 4, 6, &[7, 8], 13000, 2000), bot_tower()],
        );
        assert_eq!(out[0].traded, None);
        assert_eq!(out[0].consequence, 2.0);
    }

    // ═════ Rust 新增 ═════
    /// JSON 形状同 TS：kind 小写、camelCase 键、无缺位 / 未换资源时省略 absentPartner / traded
    #[test]
    fn should_serialize_attributed_death_like_ts() {
        let out = deaths_of(
            vec![frame(6 * MIN, vec![at(5, 7000, 7000)])],
            vec![
                kill(6 * MIN, 4, 9, &[10], 12000, 2000),
                kill(7 * MIN, 1, 6, &[], 1000, 10000),
            ],
        );
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v[0]["kind"], "isolated");
        assert_eq!(v[0]["victimId"], 4);
        assert_eq!(v[0]["absentPartner"]["participantId"], 5);
        assert!(v[1].get("absentPartner").is_none() && v[1].get("traded").is_none());
        let back: Vec<AttributedDeath> = serde_json::from_value(v).unwrap();
        assert_eq!(back, out);
    }

    #[test]
    fn should_expose_kind_table_and_chinese_names() {
        let kinds = [
            DeathKind::Solo,
            DeathKind::Isolated,
            DeathKind::Ganked,
            DeathKind::Fight,
            DeathKind::Collapse,
            DeathKind::Other,
        ];
        assert_eq!(
            kinds.map(|k| k.responsibility()),
            [1.0, 1.0, 0.5, 0.6, 0.3, 0.8]
        );
        assert_eq!(
            kinds.map(|k| k.cn()),
            [
                "单杀",
                "孤立阵亡",
                "被抓",
                "团战阵亡",
                "队友先崩",
                "其他阵亡"
            ]
        );
        assert_eq!(NO_TIMELINE_RESPONSIBILITY, 0.8);
        assert_eq!(LANE_PHASE_MS, 840000);
    }

    /// P2-F2 只改死亡卡文本，阵亡归责不看开关（「先判队友先崩、孤立只看未倒队友」2026-11-29 试过、标注 96→95，推迟为待办）：
    /// 下面两个场景若按那版顺序会翻类型，现在全开 / 全关都保持 TS 判定
    #[test]
    fn should_keep_ts_attribution_order_regardless_of_p2_f2() {
        use crate::match_analysis::Fixes;
        let with = |frames: Vec<SlimFrame>, events: Vec<SlimEvent>, fixes: Fixes| {
            let mut i = input(timeline(frames, events));
            i.fixes = fixes;
            attribute_deaths(&i)
        };
        // 1、2 号 25 秒前死在 3 号附近（约 2121 码，帧位置停在倒地处）：TS 先判孤立
        let pos = vec![at(1, 8500, 8500), at(2, 8500, 8500)];
        let frames = vec![
            frame(19 * MIN, pos.clone()),
            frame(20 * MIN, pos),
            frame(21 * MIN, vec![]),
        ];
        let events = vec![
            kill(20 * MIN - 25000, 1, 8, &[], 8500, 8500),
            kill(20 * MIN - 25000, 2, 8, &[], 8500, 8500),
            kill(20 * MIN, 3, 7, &[], 7000, 7000),
        ];
        for fixes in [Fixes::ALL, Fixes::NONE] {
            let out = with(frames.clone(), events.clone(), fixes);
            assert_eq!(out[2].kind, DeathKind::Isolated, "{fixes:?}");
        }
        // 4 号 3 秒前死在 5 号身边：已倒的 4 号仍算最近队友，5 号判其他（不判孤立）
        let pos = vec![at(4, 7000, 7000), at(5, 7200, 7000)];
        let frames = vec![frame(19 * MIN, pos.clone()), frame(21 * MIN, pos)];
        let events = vec![
            kill(20 * MIN, 4, 6, &[7, 8, 9], 7000, 7000),
            kill(20 * MIN + 3000, 5, 7, &[6, 8, 9], 7200, 7000),
        ];
        assert_eq!(
            with(frames.clone(), events.clone(), Fixes::ALL),
            with(frames, events, Fixes::NONE)
        );
    }
}
