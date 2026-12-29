//! # 合成会话构造器（单测与对拍共用）
//!
//! 只造合成数据（名字如「合成甲」「斗魂一」，puuid 以 `syn-` 开头），不含任何真实玩家信息。
//! 只填提示词会读的字段，其余走 `Default`。

use std::collections::HashMap;

use crate::command::session::{PreGroupMarker, SessionData, SessionSummoner, Subteam};
use crate::command::user_tag::{OneGamePlayer, RankTag};
use crate::fandom::patch_notes::{ChampionPatchNote, ChangeDirection};
use crate::lcu::api::champion_select::ChampSelectView;
use crate::lcu::api::match_history::Game;
use crate::lcu::api::model::{Participant, Stats};
use crate::lcu::api::summoner::Summoner;
use crate::opgg::data::{ChampionMeta, LaneCounter};

/// 一局近期战绩（本人恒为 `participants[0]`）；`kda` 为 (击杀, 死亡, 助攻)
pub fn game(
    champion_id: i32,
    win: bool,
    kda: (i32, i32, i32),
    damage: i32,
    gold: i32,
    queue: &str,
) -> Game {
    Game {
        queue_name: queue.to_string(),
        participants: vec![Participant {
            champion_id,
            stats: Stats {
                win,
                kills: kda.0,
                deaths: kda.1,
                assists: kda.2,
                total_damage_dealt_to_champions: damage,
                gold_earned: gold,
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// 一名会话玩家：等级 30、无段位、近期数据全 0、无战绩、未在加载
pub fn player(name: &str, puuid: &str, champion_id: i32) -> SessionSummoner {
    SessionSummoner {
        champion_id,
        champion_key: format!("champion_{champion_id}"),
        summoner: Summoner {
            game_name: name.to_string(),
            tag_line: "SYN".to_string(),
            summoner_level: 30,
            puuid: puuid.to_string(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// 写近期数据；`avg` 为 (场均击杀, 场均死亡, 场均助攻)。`select_mode_cn` 置非空（前端据此判断「已计算」）
pub fn set_recent(
    p: &mut SessionSummoner,
    wins: i32,
    losses: i32,
    kda: f64,
    avg: (f64, f64, f64),
    group_rate: i32,
    damage_rate: i32,
) {
    let r = &mut p.user_tag.recent_data;
    r.select_wins = wins;
    r.select_losses = losses;
    r.kda = kda;
    r.kills = avg.0;
    r.deaths = avg.1;
    r.assists = avg.2;
    r.group_rate = group_rate;
    r.damage_dealt_to_champions_rate = damage_rate;
    r.select_mode_cn = "单双排位".to_string();
}

/// 单双排段位中文
pub fn set_tier(p: &mut SessionSummoner, tier_cn: &str) {
    p.rank.queue_map.ranked_solo_5x5.tier_cn = tier_cn.to_string();
}

/// 预组队标记
pub fn pre_group(p: &mut SessionSummoner, name: &str) {
    p.pre_group_markers = PreGroupMarker {
        name: name.to_string(),
        marker_type: "info".to_string(),
    };
}

/// 一条用户标签
pub fn tag(good: bool, name: &str, desc: &str) -> RankTag {
    RankTag {
        good,
        tag_name: name.to_string(),
        tag_desc: desc.to_string(),
    }
}

/// 一条「遇见过」记录
pub fn meet(is_my_team: bool, win: bool) -> OneGamePlayer {
    OneGamePlayer {
        index: 0,
        game_id: 0,
        puuid: String::new(),
        game_created_at: String::new(),
        is_my_team,
        game_name: String::new(),
        tag_line: String::new(),
        champion_id: 0,
        champion_key: String::new(),
        kills: 0,
        deaths: 0,
        assists: 0,
        win,
        queue_id_cn: String::new(),
        is_remake: false,
    }
}

/// 一份会话；`game_mode == "CHERRY"` 时为多队；`champ_select` 为空
pub fn session(
    phase: &str,
    queue_id: i32,
    type_cn: &str,
    game_mode: &str,
    my_subteam_id: i32,
    subteams: Vec<(i32, Vec<SessionSummoner>)>,
) -> SessionData {
    SessionData {
        phase: phase.to_string(),
        queue_type: String::new(),
        type_cn: type_cn.to_string(),
        queue_id,
        game_mode: game_mode.to_string(),
        is_multi_team: game_mode == "CHERRY",
        my_subteam_id,
        subteams: subteams
            .into_iter()
            .map(|(subteam_id, players)| Subteam {
                subteam_id,
                players,
            })
            .collect(),
        cherry_subteams_pending: false,
        champ_select: None,
    }
}

/// 选人期结构化视图
pub fn champ_select(stage: &str, my_bans: &[i32], their_bans: &[i32]) -> ChampSelectView {
    ChampSelectView {
        stage: stage.to_string(),
        my_bans: my_bans.to_vec(),
        their_bans: their_bans.to_vec(),
    }
}

/// OP.GG 英雄元数据（只有 position / tier / winRate 进提示词）
pub fn meta(champion_id: i32, position: &str, tier: i32, win_rate: f64) -> ChampionMeta {
    ChampionMeta {
        champion_id,
        position: position.to_string(),
        tier,
        rank: 1,
        rank_prev_patch: 0,
        win_rate,
        pick_rate: 0.1,
        ban_rate: 0.05,
        role_rate: 0.9,
        is_main_position: true,
    }
}

/// OP.GG 对线克制
pub fn counter(opponent_id: i32, position: &str, subject_win_rate: f64, play: i64) -> LaneCounter {
    LaneCounter {
        opponent_id,
        position: position.to_string(),
        subject_win_rate,
        play,
    }
}

/// 版本改动
pub fn patch(direction: ChangeDirection, lines: &[&str]) -> ChampionPatchNote {
    ChampionPatchNote {
        champion: "合成（12月11日更新）".to_string(),
        direction,
        lines: lines.iter().map(|s| s.to_string()).collect(),
    }
}

/// 英雄名表
pub fn names(pairs: &[(i64, &str)]) -> HashMap<i64, String> {
    pairs.iter().map(|(k, v)| (*k, v.to_string())).collect()
}
