//! # 事实卡（TS `matchDetail/prompts/factCard.ts`）：每行都带主语的中文事实，防张冠李戴

use super::profile::RecentProfile;
use crate::match_analysis::js::{js_num_string, js_round};
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::snapshot::{MultiKills, SnapshotPlayer};
use crate::match_analysis::MatchSnapshot;

/// 分路中文（TS `POSITION_CN`）；无对应为 `None`
pub fn position_cn(p: TeamPosition) -> Option<&'static str> {
    match p {
        TeamPosition::Top => Some("上单"),
        TeamPosition::Jungle => Some("打野"),
        TeamPosition::Middle => Some("中单"),
        TeamPosition::Bottom => Some("下路"),
        TeamPosition::Utility => Some("辅助"),
        TeamPosition::Unknown => None,
    }
}

/// 卡片标题里的身份：`蔚（玩家7｜败方｜打野）`
pub fn identity(p: &SnapshotPlayer) -> String {
    let segs: Vec<&str> = [
        Some(p.name.as_str()),
        Some(if p.win { "胜方" } else { "败方" }),
        position_cn(p.team_position),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect();
    format!("{}（{}）", p.champion, segs.join("｜"))
}

fn multi_kill_text(mk: &MultiKills) -> String {
    let parts: Vec<String> = [
        (mk.double, "双杀"),
        (mk.triple, "三杀"),
        (mk.quadra, "四杀"),
        (mk.penta, "五杀"),
    ]
    .into_iter()
    .filter(|(n, _)| *n != 0)
    .map(|(n, cn)| format!("{cn} {n} 次"))
    .collect();
    if parts.is_empty() {
        "无".to_string()
    } else {
        parts.join("、")
    }
}

/// 近期画像的人话（TS `profileText`）
pub fn profile_text(rp: Option<&RecentProfile>) -> String {
    let Some(rp) = rp else {
        return "无数据（禁止评价熟练度与是否补位）".to_string();
    };
    let pct = |r: f64| format!("{}%", js_num_string(js_round(r * 100.0)));
    let mut parts: Vec<String> = Vec::new();
    parts.push(if rp.main_position == "UNCLEAR" {
        "主玩位置不固定".to_string()
    } else {
        let cn = TeamPosition::parse_lane(&rp.main_position).and_then(position_cn);
        format!("主玩{}", cn.unwrap_or(rp.main_position.as_str()))
    });
    parts.push(
        if rp.is_off_role {
            if rp.off_role_severity == "severe" {
                "本局严重补位"
            } else {
                "本局轻度补位"
            }
        } else {
            "本局非补位"
        }
        .to_string(),
    );
    match &rp.current_champion_mastery {
        Some(m) if m.is_first_time_in_recent => parts.push("本英雄近期首次使用".to_string()),
        Some(m) => parts.push(format!(
            "本英雄近期 {} 场、胜率 {}{}",
            m.games_in_recent,
            pct(m.win_rate),
            if m.is_onetrick { "（绝活）" } else { "" }
        )),
        None => {}
    }
    parts.push(format!(
        "近期胜率 {}、近期 KDA {}",
        pct(rp.recent_win_rate),
        js_num_string(rp.recent_kda)
    ));
    if let Some(s) = rp.streak.as_ref().filter(|s| s.count >= 2) {
        parts.push(format!(
            "近期 {} 连{}",
            s.count,
            if s.kind == "win" { "胜" } else { "败" }
        ));
    }
    if let Some(note) = rp.note.as_deref().filter(|n| !n.is_empty()) {
        parts.push(format!("使用者备注（主观，仅供参考）：{note}"));
    }
    parts.join("；")
}

/// 单个玩家的事实卡：每行以英雄名开头（TS `playerFactCard`；画像单独传，TS 读 `p.recentProfile`）
pub fn player_fact_card(p: &SnapshotPlayer, profile: Option<&RecentProfile>) -> String {
    let c = &p.champion;
    let n = js_num_string;
    [
        format!(
            "- {c} 战绩：{} 杀 / {} 死 / {} 助攻，KDA {}",
            p.kills,
            p.deaths,
            p.assists,
            n(p.kda)
        ),
        format!(
            "- {c} 输出：伤害 {}，伤害占比 {}%，每分钟伤害 {}",
            p.damage,
            n(p.damage_share),
            n(p.dpm)
        ),
        format!(
            "- {c} 承伤：承伤 {}，承伤占比 {}%",
            p.taken,
            n(p.damage_taken_share)
        ),
        format!(
            "- {c} 经济：{} 金币，经济占比 {}%，每分钟经济 {}",
            p.gold,
            n(p.gold_share),
            n(p.gpm)
        ),
        format!("- {c} 补刀：{}，每分钟补刀 {}", p.cs, n(p.csm)),
        format!("- {c} 参团率：{}%", n(p.kill_participation)),
        format!(
            "- {c} 视野得分：{}",
            p.ward_score.map_or_else(
                || "无数据（国服战绩不下发，禁止评价视野）".to_string(),
                |w| w.to_string()
            )
        ),
        format!("- {c} 多杀：{}", multi_kill_text(&p.multi_kills)),
        format!("- {c} 近期画像：{}", profile_text(profile)),
    ]
    .join("\n")
}

/// 双方队伍总数据（TS `teamFactLines`）；`focus` 为单人复盘目标所在队伍
pub fn team_fact_lines(snapshot: &MatchSnapshot, focus: Option<i64>) -> String {
    snapshot
        .teams
        .iter()
        .map(|t| {
            let tag = match focus {
                None => "",
                Some(f) if f == t.team_id => "（目标玩家所在队伍）",
                Some(_) => "（对面）",
            };
            format!(
                "- {}{tag}：总击杀 {}，总死亡 {}，总助攻 {}，总经济 {}，总伤害 {}",
                t.result,
                t.total_kills,
                t.total_deaths,
                t.total_assists,
                t.total_gold,
                t.total_damage
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
