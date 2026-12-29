//! # UserTag 命令模块
//!
//! 用户标签与近期数据：基于对局记录计算 KDA、胜率、好友/纠纷率等，生成标签与「遇到过的人」等。
//!
//! ## 主要功能
//!
//! - **标签生成**: 根据配置规则生成用户标签（连胜、连败、娱乐玩家等）
//! - **近期数据**: 计算 KDA、胜率、经济、伤害等统计数据
//! - **好友/纠纷检测**: 分析历史对局找出经常同队或对战的人
//! - **同场玩家**: 记录近期同场的所有玩家信息
//!
//! ## 数据结构
//!
//! ```text
//! UserTag
//!     ├── recent_data: RecentData
//!     │       ├── kda, kills, deaths, assists
//!     │       ├── select_wins, select_losses
//!     │       ├── group_rate, gold_rate, damage_rate
//!     │       ├── friend_and_dispute: FriendAndDispute
//!     │       └── one_game_players_map
//!     └── tag: Vec<RankTag>
//! ```
//!
//! ## 标签配置系统
//!
//! 标签不再硬编码，而是通过 `user_tag_config` 模块动态配置。
//! 配置支持复杂的条件树（AND/OR/NOT）和历史数据筛选。
//!
//! ## 使用示例
//!
//! ```rust,ignore
//! // 获取用户标签
//! let user_tag = get_user_tag_by_puuid(&puuid, 420, None).await?; // 420 = 单双排，当前英雄未知传 None
//!
//! // 访问数据
//! println!("KDA: {}", user_tag.recent_data.kda);
//! println!("标签: {:?}", user_tag.tag);
//! ```

use crate::command::user_tag_config;
use crate::lcu::api::match_history::MatchHistory;
use crate::lcu::api::summoner::Summoner;
use moka::future::Cache;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;

/// 单场对局中的一名玩家摘要（用于「遇到过的人」等展示）。
///
/// # 字段说明
///
/// - `index`: 在战绩列表中的索引
/// - `game_id`: 对局 ID
/// - `puuid`: 玩家 PUUID
/// - `game_created_at`: 对局创建时间
/// - `is_my_team`: 是否与我同队
/// - `game_name`: 游戏名称
/// - `tag_line`: 标签线（#后面的数字）
/// - `champion_id`: 英雄 ID
/// - `champion_key`: 英雄键名
/// - `kills`, `deaths`, `assists`: KDA 数据
/// - `win`: 是否胜利
/// - `queue_id_cn`: 队列模式中文名
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct OneGamePlayer {
    /// 在战绩列表中的索引
    pub index: i32,
    /// 对局 ID
    pub game_id: i64,
    /// 玩家 PUUID
    pub puuid: String,
    /// 对局创建时间
    pub game_created_at: String,
    /// 是否与我同队
    pub is_my_team: bool,
    /// 游戏名称
    pub game_name: String,
    /// 标签线
    pub tag_line: String,
    /// 英雄 ID
    pub champion_id: i32,
    /// 英雄键名
    pub champion_key: String,
    /// 击杀数
    pub kills: i32,
    /// 死亡数
    pub deaths: i32,
    /// 助攻数
    pub assists: i32,
    /// 是否胜利
    pub win: bool,
    /// 队列模式中文名
    pub queue_id_cn: String,
    /// 是否重开局。只供本模块算胜负，不下发给前端
    #[serde(skip)]
    pub is_remake: bool,
}

/// 单个玩家的汇总信息（用于好友/纠纷列表）。
///
/// # 字段说明
///
/// - `win_rate`: 与该玩家的胜率
/// - `wins`: 胜利场次
/// - `losses`: 失败场次
/// - `summoner`: 召唤师信息
/// - `one_game_player`: 详细对局记录
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OneGamePlayerSummoner {
    /// 与该玩家的胜率
    pub win_rate: i32,
    /// 胜利场次
    pub wins: i32,
    /// 失败场次
    pub losses: i32,
    /// 召唤师信息
    #[serde(rename = "Summoner")]
    pub summoner: Summoner,
    /// 详细对局记录
    #[serde(rename = "OneGamePlayer")]
    pub one_game_player: Vec<OneGamePlayer>,
}

/// 用户标签。
///
/// # 字段说明
///
/// - `good`: 是否为正面标签
/// - `tag_name`: 标签名称
/// - `tag_desc`: 标签描述
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RankTag {
    /// 是否为正面标签
    pub good: bool,
    /// 标签名称
    pub tag_name: String,
    /// 标签描述
    pub tag_desc: String,
}

/// 好友与纠纷统计。
///
/// # 字段说明
///
/// - `friends_rate`: 与好友组队的胜率
/// - `dispute_rate`: 与"冤家"对战的胜率
/// - `friends_summoner`: 好友列表
/// - `dispute_summoner`: "冤家"列表
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct FriendAndDispute {
    /// 与好友组队的胜率
    pub friends_rate: i32,
    /// 与"冤家"对战的胜率
    pub dispute_rate: i32,
    /// 好友列表
    pub friends_summoner: Vec<OneGamePlayerSummoner>,
    /// "冤家"列表
    pub dispute_summoner: Vec<OneGamePlayerSummoner>,
}

/// 近期数据统计。
///
/// 基于最近对局计算的各种统计数据。
///
/// # 字段说明
///
/// - `kda`, `kills`, `deaths`, `assists`: KDA 相关数据
/// - `select_mode`: 筛选的队列模式
/// - `select_mode_cn`: 队列模式中文名
/// - `select_wins`, `select_losses`: 胜负场次
/// - `group_rate`: 参团率
/// - `average_gold`, `gold_rate`: 平均经济和金币占比
/// - `average_damage_dealt_to_champions`, `damage_dealt_to_champions_rate`: 平均伤害和伤害占比
/// - `friend_and_dispute`: 好友/纠纷统计
/// - `one_game_players_map`: 同场玩家映射（用于预组队检测）
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct RecentData {
    /// KDA 值
    pub kda: f64,
    /// 平均击杀
    pub kills: f64,
    /// 平均死亡
    pub deaths: f64,
    /// 平均助攻
    pub assists: f64,
    /// 筛选的队列模式
    pub select_mode: i32,
    /// 队列模式中文名
    pub select_mode_cn: String,
    /// 胜利场次
    pub select_wins: i32,
    /// 失败场次
    pub select_losses: i32,
    /// 参团率
    pub group_rate: i32,
    /// 平均经济
    pub average_gold: i32,
    /// 金币占比
    pub gold_rate: i32,
    /// 平均对英雄伤害
    pub average_damage_dealt_to_champions: i32,
    /// 伤害占比
    pub damage_dealt_to_champions_rate: i32,
    /// 好友/纠纷统计
    pub friend_and_dispute: FriendAndDispute,
    /// 同场玩家映射
    pub one_game_players_map: Option<HashMap<String, Vec<OneGamePlayer>>>,
}

/// 用户标签完整数据结构。
///
/// # 字段说明
///
/// - `recent_data`: 近期统计数据
/// - `tag`: 标签列表
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct UserTag {
    /// 近期统计数据
    pub recent_data: RecentData,
    /// 标签列表
    pub tag: Vec<RankTag>,
}

/// 根据召唤师名称获取用户标签。
///
/// # 参数
///
/// - `name`: 召唤师名称
/// - `mode`: 队列模式 ID（用于筛选统计范围）
///
/// # 返回值
///
/// - `Ok(UserTag)`: 用户标签数据
/// - `Err(String)`: 查询失败时的错误信息
#[tauri::command]
pub async fn get_user_tag_by_name(name: &str, mode: i32) -> Result<UserTag, String> {
    let summoner = Summoner::get_summoner_by_name(name).await?;
    // 按名称查询没有选人上下文，当前英雄未知，传 None
    get_user_tag_by_puuid(&summoner.puuid, mode, None).await
}

/// 根据 PUUID 获取用户标签（核心函数）。
///
/// # 参数
///
/// - `puuid`: 召唤师 PUUID
/// - `mode`: 队列模式 ID（0 表示所有模式）
/// - `champion_id`: 当前选用的英雄 ID（选人/对局会话中已知时传入，用于 `CurrentChampion` 条件；未知传 `None`）
///
/// # 返回值
///
/// - `Ok(UserTag)`: 用户标签数据
/// - `Err(String)`: 查询失败时的错误信息
///
/// # 处理流程
///
/// 1. 获取最近 20 场对局记录
/// 2. 补充对局详情
/// 3. 根据配置生成标签
/// 4. 提取同场玩家信息
/// 5. 计算 KDA、胜率等统计数据
/// 6. 计算好友/纠纷统计
#[tauri::command]
pub async fn get_user_tag_by_puuid(
    puuid: &str,
    mode: i32,
    champion_id: Option<i32>,
) -> Result<UserTag, String> {
    let key = user_tag_cache_key(puuid, mode, champion_id);
    USER_TAG_CACHE
        .try_get_with(key, compute_user_tag(puuid, mode, champion_id))
        .await
        .map_err(|e| e.to_string())
}

/// 用户标签缓存，key 见 [`user_tag_cache_key`]。
///
/// 标签只由近 20 场战绩与标签配置决定：战绩与本缓存在换局时一起清空
/// （[`crate::game_cache`]），标签配置保存时单独清空（[`save_tag_configs`]）。
/// 选人期 session 每轮重建都要为 10 人算标签，缓存后只有换了英雄的人需要重算。
///
/// [`save_tag_configs`]: crate::command::user_tag_config::save_tag_configs
static USER_TAG_CACHE: LazyLock<Cache<String, UserTag>> = LazyLock::new(|| {
    Cache::builder()
        .expire_after(crate::game_cache::GameScopedExpiry)
        .max_capacity(100)
        .build()
});

/// 标签缓存 key：puuid + 模式 + 当前英雄。
///
/// 模式决定近期数据的统计口径；英雄参与 `CurrentChampion` 条件，换英雄必须重算。
fn user_tag_cache_key(puuid: &str, mode: i32, champion_id: Option<i32>) -> String {
    format!("{}|{}|{}", puuid, mode, champion_id.unwrap_or(0))
}

/// 清空用户标签缓存（换局、标签配置变更时调用）。
pub fn invalidate_cache() {
    USER_TAG_CACHE.invalidate_all();
}

/// 计算用户标签（不走缓存），流程见 [`get_user_tag_by_puuid`]。
async fn compute_user_tag(
    puuid: &str,
    mode: i32,
    champion_id: Option<i32>,
) -> Result<UserTag, String> {
    log::info!("get_user_tag_by_puuid: {}, mode: {}", puuid, mode);
    let mut match_history = MatchHistory::get_match_history_by_puuid(puuid, 0, 19).await?;
    match_history.enrich_game_detail().await?;
    match_history.calculate()?; // damageShare 依赖预计算的伤害占比

    let mut tags = Vec::new();

    // Update: Use dynamic tag configuration
    let configs = user_tag_config::load_config().await;
    for config in configs {
        if let Some(tag) = config.evaluate(&match_history, mode, champion_id) {
            tags.push(tag);
        }
    }

    // The following old hardcoded tag logic is replaced by the config system above.
    // Keeping this comment for reference.
    /*
    // 判断是否是连胜
    let streak_tag = is_streak_tag(&match_history);
    if !streak_tag.tag_name.is_empty() {
        tags.push(streak_tag);
    }

    // 判断是否连败
    let losing_tag = is_losing_tag(&match_history);
    if !losing_tag.tag_name.is_empty() {
        tags.push(losing_tag);
    }

    // 判断是否是娱乐玩家
    let casual_tag = is_casual_tag(&match_history);
    if !casual_tag.tag_name.is_empty() {
        tags.push(casual_tag);
    }

    // 判断是否是特殊玩家
    let special_player_tags = is_special_player_tag(&match_history);
    tags.extend(special_player_tags);
    */

    // 获取该玩家局内的所有玩家
    let one_game_player_map = get_one_game_players(&match_history);

    // 计算 kda,胜率,参团率,伤害转换率
    let (kills, deaths, assists) = count_kda(&match_history, mode);
    let kda = if deaths > 0.0 {
        (kills + assists) / deaths
    } else {
        kills + assists
    };
    let kda = (kda * 10.0).trunc() / 10.0;
    let kills = (kills * 10.0).trunc() / 10.0;
    let deaths = (deaths * 10.0).trunc() / 10.0;
    let assists = (assists * 10.0).trunc() / 10.0;

    let (select_wins, select_losses) = count_win_and_loss(&match_history, mode);
    let (
        group_rate,
        average_gold,
        gold_rate,
        average_damage_dealt_to_champions,
        damage_dealt_to_champions_rate,
    ) = count_gold_and_group_and_damage_dealt_to_champions(&match_history, mode);

    let select_mode_cn = crate::lcu::api::game_queue::mode_display_name(mode);

    let mut user_tag = UserTag {
        recent_data: RecentData {
            kda,
            kills,
            deaths,
            assists,
            select_mode: mode,
            select_mode_cn,
            select_wins,
            select_losses,
            group_rate,
            average_gold,
            gold_rate,
            average_damage_dealt_to_champions,
            damage_dealt_to_champions_rate,
            friend_and_dispute: FriendAndDispute::default(),
            one_game_players_map: Some(one_game_player_map.clone()),
        },
        tag: tags,
    };

    // 计算朋友组队胜率和冤家组队胜率
    count_friend_and_dispute(
        &one_game_player_map,
        &mut user_tag.recent_data,
        puuid,
        Summoner::get_summoner_by_puuid,
    )
    .await;

    Ok(user_tag)
}

/// 从战绩中提取同场玩家信息。
///
/// 遍历所有对局，收集每个同场玩家的信息。
///
/// # 参数
///
/// - `match_history`: 对局记录
///
/// # 返回值
///
/// PUUID 到对局记录列表的映射
fn get_one_game_players(match_history: &MatchHistory) -> HashMap<String, Vec<OneGamePlayer>> {
    let mut one_game_player_map = HashMap::new();

    for (index, game) in match_history.games.games.iter().enumerate() {
        let my_team_id = game.participants[0].team_id;

        for (i, participant_identity) in game.game_detail.participant_identities.iter().enumerate()
        {
            // 跳过机器人和没有puuid的玩家
            if participant_identity.player.puuid.is_empty() {
                continue;
            }

            let puuid = participant_identity.player.puuid.clone();

            if let Some(participant) = game.game_detail.participants.get(i) {
                let queue_id_cn = u32::try_from(game.queue_id)
                    .ok()
                    .and_then(crate::lcu::api::game_queue::queue_name)
                    .unwrap_or_else(|| {
                        if game.game_mode == "CHERRY" {
                            "斗魂竞技场".to_string()
                        } else {
                            "未知模式".to_string()
                        }
                    });

                let one_game_player = OneGamePlayer {
                    index: index as i32,
                    game_id: game.game_id,
                    puuid: puuid.clone(),
                    game_created_at: game.game_creation_date.clone(),
                    is_my_team: my_team_id == participant.team_id,
                    game_name: participant_identity.player.game_name.clone(),
                    tag_line: participant_identity.player.tag_line.clone(),
                    champion_id: participant.champion_id,
                    champion_key: format!("champion_{}", participant.champion_id),
                    kills: participant.stats.kills,
                    deaths: participant.stats.deaths,
                    assists: participant.stats.assists,
                    win: participant.stats.win,
                    queue_id_cn,
                    is_remake: i64::from(game.game_duration) < crate::ai_review::REMAKE_MAX_SECONDS,
                };

                one_game_player_map
                    .entry(puuid)
                    .or_insert_with(Vec::new)
                    .push(one_game_player);
            }
        }
    }

    one_game_player_map
}

/// 计算好友和纠纷统计。
///
/// 分析同场玩家数据，找出经常同队（好友）或经常对战（冤家）的玩家。
///
/// # 参数
///
/// - `one_game_players_map`: 同场玩家映射
/// - `recent_data`: 输出数据结构
/// - `my_puuid`: 当前用户的 PUUID（用于排除自己）
///
/// # 判定逻辑
///
/// - 好友：同场次数 >= 3 且所有场次都是同队
/// - 冤家：同场次数 >= 3 且至少一场是对战
async fn count_friend_and_dispute(
    one_game_players_map: &HashMap<String, Vec<OneGamePlayer>>,
    recent_data: &mut RecentData,
    my_puuid: &str,
    mut lookup: impl AsyncFnMut(&str) -> Result<Summoner, String>,
) {
    let mut friends = Vec::new();
    let mut rivals = Vec::new();
    for (puuid, games) in one_game_players_map {
        if games.len() < 3 || puuid == my_puuid {
            continue;
        }
        let teammate = games.iter().all(|g| g.is_my_team);
        let mut wins = 0;
        let mut losses = 0;
        for game in games
            .iter()
            .filter(|g| g.is_my_team == teammate && !g.is_remake)
        {
            if game.win {
                wins += 1;
            } else {
                losses += 1;
            }
        }
        let group = if teammate { &mut friends } else { &mut rivals };
        group.push((puuid, games, wins, losses));
    }

    let result = &mut recent_data.friend_and_dispute;
    for (mut group, rate, list) in [
        (
            friends,
            &mut result.friends_rate,
            &mut result.friends_summoner,
        ),
        (
            rivals,
            &mut result.dispute_rate,
            &mut result.dispute_summoner,
        ),
    ] {
        // 汇总覆盖全部候选，资料查询失败或只展示五人都不应改变分母。
        let total_wins = group.iter().map(|(_, _, wins, _)| wins).sum();
        let total_games = group.iter().map(|(_, _, wins, losses)| wins + losses).sum();
        *rate = percentage(total_wins, total_games);
        group.sort_unstable_by_key(|(id, _, wins, losses)| (std::cmp::Reverse(wins + losses), *id));
        list.clear();
        for (id, games, wins, losses) in group {
            let Ok(summoner) = lookup(id).await else {
                continue;
            };
            list.push(OneGamePlayerSummoner {
                win_rate: percentage(wins, wins + losses),
                wins,
                losses,
                summoner,
                one_game_player: games.clone(),
            });
            if list.len() == 5 {
                break;
            }
        }
    }
}

fn percentage(value: i32, total: i32) -> i32 {
    if total == 0 {
        0
    } else {
        (i64::from(value) * 100 / i64::from(total)) as i32
    }
}

/// 计算经济、参团率和伤害数据。
///
/// # 参数
///
/// - `match_history`: 对局记录
/// - `mode`: 队列模式筛选（0 表示所有模式）
///
/// # 返回值
///
/// (参团率, 平均经济, 金币占比, 平均伤害, 伤害占比)
fn count_gold_and_group_and_damage_dealt_to_champions(
    match_history: &MatchHistory,
    mode: i32,
) -> (i32, i32, i32, i32, i32) {
    let mut count = 0;
    let mut my_gold = 0;
    let mut all_gold = 0;
    let mut my_ka = 0;
    let mut all_k = 0;
    let mut my_damage_dealt_to_champions = 0;
    let mut all_damage_dealt_to_champions = 0;

    for game in &match_history.games.games {
        if i64::from(game.game_duration) < crate::ai_review::REMAKE_MAX_SECONDS {
            continue;
        }
        // 模式筛选按中文名分组匹配（如「人机(入门)」对应新旧 830/870 两个队列 ID）
        if mode != 0
            && !crate::constant::game::queue_ids_same_group(game.queue_id as u32, mode as u32)
        {
            continue;
        }

        // CHERRY/斗魂的 teamId 是大组(100/200 各 9 人 = 3 小队),
        // 占比/参团率必须按 stats.playerSubteamId 算 2~3 人小队，而不是 9 人大组
        let is_cherry = game.game_mode == "CHERRY";
        for participant0 in &game.participants {
            my_gold += participant0.stats.gold_earned;
            my_ka += participant0.stats.kills + participant0.stats.assists;
            my_damage_dealt_to_champions += participant0.stats.total_damage_dealt_to_champions;

            let my_subteam = participant0.stats.player_subteam_id;
            for participant in &game.game_detail.participants {
                let same_team = if is_cherry && my_subteam > 0 {
                    participant.stats.player_subteam_id == my_subteam
                } else {
                    participant0.team_id == participant.team_id
                };
                if same_team {
                    all_gold += participant.stats.gold_earned;
                    all_k += participant.stats.kills;
                    all_damage_dealt_to_champions +=
                        participant.stats.total_damage_dealt_to_champions;
                }
            }
        }
        count += 1;
    }

    if count == 0 {
        return (0, 0, 0, 0, 0);
    }
    (
        percentage(my_ka, all_k),
        my_gold / count,
        percentage(my_gold, all_gold),
        my_damage_dealt_to_champions / count,
        percentage(my_damage_dealt_to_champions, all_damage_dealt_to_champions),
    )
}

/// 计算胜负场次。
///
/// # 参数
///
/// - `match_history`: 对局记录
/// - `mode`: 队列模式筛选（0 表示所有模式）
///
/// # 返回值
///
/// (胜场, 负场)
fn count_win_and_loss(match_history: &MatchHistory, mode: i32) -> (i32, i32) {
    let mut select_wins = 0;
    let mut select_losses = 0;

    for game in &match_history.games.games {
        if i64::from(game.game_duration) < crate::ai_review::REMAKE_MAX_SECONDS {
            continue;
        }
        // 模式筛选按中文名分组匹配（如「人机(入门)」对应新旧 830/870 两个队列 ID）
        if mode == 0
            || crate::constant::game::queue_ids_same_group(game.queue_id as u32, mode as u32)
        {
            if game.participants[0].stats.win {
                select_wins += 1;
            } else {
                select_losses += 1;
            }
        }
    }

    (select_wins, select_losses)
}

/// 计算 KDA 数据。
///
/// # 参数
///
/// - `match_history`: 对局记录
/// - `mode`: 队列模式筛选（0 表示所有模式）
///
/// # 返回值
///
/// (平均击杀, 平均死亡, 平均助攻)
fn count_kda(match_history: &MatchHistory, mode: i32) -> (f64, f64, f64) {
    let mut count = 0;
    let mut kills = 0;
    let mut deaths = 0;
    let mut assists = 0;

    for game in &match_history.games.games {
        if i64::from(game.game_duration) < crate::ai_review::REMAKE_MAX_SECONDS {
            continue;
        }
        // 模式筛选按中文名分组匹配（如「人机(入门)」对应新旧 830/870 两个队列 ID）
        if mode != 0
            && !crate::constant::game::queue_ids_same_group(game.queue_id as u32, mode as u32)
        {
            continue;
        }

        count += 1;
        kills += game.participants[0].stats.kills;
        deaths += game.participants[0].stats.deaths;
        assists += game.participants[0].stats.assists;
    }

    if count == 0 {
        return (0., 0., 0.);
    }
    (
        kills as f64 / count as f64,
        deaths as f64 / count as f64,
        assists as f64 / count as f64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::{
        match_history::Game,
        model::{Participant, Stats},
    };

    fn history() -> MatchHistory {
        let player = Participant {
            stats: Stats {
                kills: 4,
                assists: 2,
                gold_earned: 100,
                total_damage_dealt_to_champions: 200,
                win: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut game = Game {
            game_duration: 300,
            queue_id: 420,
            participants: vec![player.clone()],
            ..Default::default()
        };
        std::sync::Arc::make_mut(&mut game.game_detail).participants = vec![player.clone(), player];
        let mut history = MatchHistory::default();
        history.games.games.push(game);
        history
    }

    #[test]
    fn averages_use_actual_games() {
        let h = history();
        assert_eq!(count_kda(&h, 0), (4., 0., 2.));
        assert_eq!(
            count_gold_and_group_and_damage_dealt_to_champions(&h, 420),
            (75, 100, 50, 200, 50)
        );
    }

    #[test]
    fn zero_denominators_return_zero() {
        let mut h = history();
        assert_eq!(count_kda(&h, 440), (0., 0., 0.));
        assert_eq!(
            count_gold_and_group_and_damage_dealt_to_champions(&h, 440),
            (0, 0, 0, 0, 0)
        );
        h.games.games[0].game_detail = Default::default();
        assert_eq!(
            count_gold_and_group_and_damage_dealt_to_champions(&h, 0),
            (0, 100, 0, 200, 0)
        );
    }

    #[test]
    fn recent_stats_skip_remakes() {
        let mut h = history();
        h.games.games[0].game_duration = 299;
        assert_eq!(count_win_and_loss(&h, 420), (0, 0));
        assert_eq!(count_kda(&h, 0), (0., 0., 0.));
        assert_eq!(
            count_gold_and_group_and_damage_dealt_to_champions(&h, 0),
            (0, 0, 0, 0, 0)
        );
    }

    #[tokio::test]
    async fn encounter_records_skip_remakes() {
        let win = OneGamePlayer {
            is_my_team: true,
            win: true,
            ..Default::default()
        };
        let remake = OneGamePlayer {
            is_my_team: true,
            is_remake: true,
            ..Default::default()
        };
        let map = HashMap::from([("a".to_owned(), vec![win.clone(), win, remake])]);
        let mut recent = RecentData::default();
        count_friend_and_dispute(&map, &mut recent, "self", async |_: &str| {
            Ok(Summoner::default())
        })
        .await;
        let friend = &recent.friend_and_dispute.friends_summoner[0];
        assert_eq!((friend.wins, friend.losses, friend.win_rate), (2, 0, 100));
        assert_eq!(recent.friend_and_dispute.friends_rate, 100);
    }

    #[tokio::test]
    async fn encounters_rank_before_lookup_and_backfill() {
        let mut map = HashMap::new();
        for (id, count) in [
            ("a", 4),
            ("b", 4),
            ("c", 5),
            ("d", 6),
            ("e", 7),
            ("f", 8),
            ("g", 3),
            ("x", 3),
            ("y", 4),
        ] {
            let game = OneGamePlayer {
                puuid: id.into(),
                is_my_team: id < "x",
                win: id == "g" || id == "y",
                ..Default::default()
            };
            map.insert(id.to_owned(), vec![game; count]);
        }
        map.get_mut("x").unwrap().extend(vec![
            OneGamePlayer {
                is_my_team: true,
                ..Default::default()
            };
            4
        ]);
        let mut calls = Vec::new();
        let mut recent = RecentData::default();
        count_friend_and_dispute(&map, &mut recent, "self", async |id: &str| {
            calls.push(id.to_owned());
            if id == "e" {
                return Err("missing".into());
            }
            Ok(Summoner::default())
        })
        .await;
        assert_eq!(calls, ["f", "e", "d", "c", "a", "b", "y", "x"]);
        let result = recent.friend_and_dispute;
        assert_eq!(result.friends_summoner.len(), 5);
        assert_eq!((result.friends_rate, result.dispute_rate), (8, 57));
    }
}
