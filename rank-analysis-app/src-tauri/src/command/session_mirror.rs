//! # 会话镜像（3c-1）
//!
//! `analyze_game_ai` 要用与对局页同一份会话数据，但 `get_session_data` 只推事件不返回值，
//! 重跑又会领新的 `SESSION_TASK_SEQ`、把前端在途任务作废（计划决定 1）。这里在每个推送点
//! 同步更新一份镜像，合并规则逐条照搬前端 `useSessionSync`：`syncSubteams` / `syncPlayers` /
//! `updatePlayerInSubteam` / `updatePreGroupMarkers`（含 `playerSignature` 跳过与「已计算标签不回退」）。
//! 空 phase 事件忽略：结算后对局页保留上一局，AI 分析仍可用（同现状）。

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

use super::session::{PreGroupMarker, SessionData, SessionSummoner, Subteam};
use crate::match_analysis::js::js_num_string;

/// 合并模式：`session-basic-info` 为 `Basic`，`session-complete` 为 `Full`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    Basic,
    Full,
}

static MIRROR: LazyLock<Mutex<Option<SessionData>>> = LazyLock::new(|| Mutex::new(None));

fn mirror() -> MutexGuard<'static, Option<SessionData>> {
    MIRROR.lock().unwrap_or_else(|e| e.into_inner())
}

/// 推送 `session-basic-info` / `session-complete` 时调用
pub fn apply_session(next: &SessionData, mode: SyncMode) {
    merge_session(&mut mirror(), next, mode);
}

/// 推送 `session-player-update` 时调用
pub fn apply_player_update(subteam_id: i32, index: usize, player: &SessionSummoner) {
    merge_player_update(&mut mirror(), subteam_id, index, player);
}

/// 推送 `session-pre-group` 时调用
pub fn apply_pre_group(markers: &HashMap<String, PreGroupMarker>) {
    merge_pre_group(&mut mirror(), markers);
}

/// 上一条 `game-state-changed` 的 phase（TS 监听器内的 `lastMonitorPhase`，初值空串）
static LAST_MONITOR_PHASE: LazyLock<Mutex<String>> = LazyLock::new(|| Mutex::new(String::new()));

/// 测试专用：串行化所有碰全局镜像的测试（含 Task 7 的编排测试），拿到守卫时已重置
/// `MIRROR` 与 `LAST_MONITOR_PHASE`。守卫存活期间独占全局状态。
#[cfg(test)]
pub(crate) fn test_guard() -> MutexGuard<'static, ()> {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    let g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *mirror() = None;
    LAST_MONITOR_PHASE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    g
}

/// 推送 `game-state-changed` 时调用（TS `resetForNewGame` 的触发点，useSessionSync.ts:382-391）
pub fn apply_monitor_phase(phase: Option<&str>) {
    let mut last = LAST_MONITOR_PHASE.lock().unwrap_or_else(|e| e.into_inner());
    merge_monitor_phase(&mut mirror(), &mut last, phase.unwrap_or(""));
}

/// TS：`phase === 'ChampSelect' && lastMonitorPhase !== 'ChampSelect' && sessionData.phase !== 'ChampSelect'`
/// 时清场（`resetForNewGame`：phase 置空、subteams 清空 → 镜像为 `None`），随后记下 lastMonitorPhase。
pub fn merge_monitor_phase(slot: &mut Option<SessionData>, last: &mut String, phase: &str) {
    let mirror_phase = slot.as_ref().map_or("", |s| s.phase.as_str());
    if phase == "ChampSelect" && last != "ChampSelect" && mirror_phase != "ChampSelect" {
        *slot = None;
    }
    *last = phase.to_string();
}

/// 当前镜像（对局页正在展示的那份）；从未进过选人 / 对局为 `None`
pub fn snapshot() -> Option<SessionData> {
    mirror().clone()
}

/// TS `playerSignature`：同 puuid 下这些字段全相同视为「数据未变」
pub fn player_signature(p: &SessionSummoner) -> String {
    let solo = &p.rank.queue_map.ranked_solo_5x5;
    let r = &p.user_tag.recent_data;
    [
        p.summoner.puuid.clone(),
        p.champion_id.to_string(),
        if p.is_loading { "1" } else { "0" }.to_string(),
        p.match_history.games.games.len().to_string(),
        p.user_tag.tag.len().to_string(),
        p.user_tag
            .tag
            .iter()
            .map(|tag| tag.tag_name.as_str())
            .collect::<Vec<_>>()
            .join(","),
        p.meet_games.len().to_string(),
        solo.tier.clone(),
        solo.league_points.to_string(),
        p.pre_group_markers.name.clone(),
        p.pick_state.clone(),
        r.select_mode.to_string(),
        r.select_wins.to_string(),
        r.select_losses.to_string(),
        js_num_string(r.kda),
        js_num_string(r.kills),
        js_num_string(r.deaths),
        js_num_string(r.assists),
        r.group_rate.to_string(),
        r.damage_dealt_to_champions_rate.to_string(),
    ]
    .join("|")
}

/// TS `isUncomputedUserTag`
fn is_uncomputed_user_tag(p: &SessionSummoner) -> bool {
    p.user_tag.recent_data.select_mode_cn.is_empty()
}

/// TS `carryUserTagIfUncomputed`：中间包不得回退已计算的标签 / 近期数据
fn carry_user_tag_if_uncomputed(old: &SessionSummoner, new: &mut SessionSummoner) {
    if !is_uncomputed_user_tag(old) && is_uncomputed_user_tag(new) {
        new.user_tag = old.user_tag.clone();
    }
}

/// TS `applyMeta` + `syncSubteams`（空 phase 忽略）
pub fn merge_session(slot: &mut Option<SessionData>, next: &SessionData, mode: SyncMode) {
    if next.phase.is_empty() {
        return;
    }
    let cur = slot.get_or_insert_with(SessionData::default);
    cur.phase = next.phase.clone();
    cur.queue_type = next.queue_type.clone();
    cur.type_cn = next.type_cn.clone();
    cur.queue_id = next.queue_id;
    cur.game_mode = next.game_mode.clone();
    cur.is_multi_team = next.is_multi_team;
    cur.my_subteam_id = next.my_subteam_id;
    cur.cherry_subteams_pending = next.cherry_subteams_pending;
    cur.champ_select = next.champ_select.clone();
    sync_subteams(&mut cur.subteams, &next.subteams, mode);
}

/// TS `syncSubteams`
fn sync_subteams(cur: &mut Vec<Subteam>, next: &[Subteam], mode: SyncMode) {
    cur.retain(|s| next.iter().any(|n| n.subteam_id == s.subteam_id));
    for n in next {
        let idx = match cur.iter().position(|s| s.subteam_id == n.subteam_id) {
            Some(i) => i,
            None => {
                cur.push(Subteam {
                    subteam_id: n.subteam_id,
                    players: Vec::new(),
                });
                cur.len() - 1
            }
        };
        sync_players(&mut cur[idx].players, &n.players, mode);
    }
    cur.sort_by_key(|s| s.subteam_id);
}

/// TS `syncPlayers`
pub fn sync_players(cur: &mut Vec<SessionSummoner>, next: &[SessionSummoner], mode: SyncMode) {
    if next.is_empty() {
        cur.clear();
        return;
    }
    for (i, np) in next.iter().enumerate() {
        if i >= cur.len() {
            cur.push(np.clone());
            continue;
        }
        let same = cur[i].summoner.puuid == np.summoner.puuid;
        match mode {
            SyncMode::Basic => {
                if same {
                    let old = &mut cur[i];
                    old.champion_id = np.champion_id;
                    old.champion_key = np.champion_key.clone();
                    old.summoner = np.summoner.clone();
                    old.pick_state = np.pick_state.clone();
                } else {
                    cur[i] = np.clone();
                }
            }
            SyncMode::Full => {
                if same {
                    let mut new = np.clone();
                    carry_user_tag_if_uncomputed(&cur[i], &mut new);
                    if new.is_loading && !cur[i].is_loading {
                        continue;
                    }
                    if player_signature(&new) == player_signature(&cur[i]) {
                        continue;
                    }
                    // mergePlayerInPlace(old, new, false)：新包整体覆盖
                    cur[i] = new;
                } else if !cur[i].is_loading && np.is_loading {
                    // 已加载的玩家被刷成无身份占位：保留旧内容等真实数据
                } else {
                    cur[i] = np.clone();
                }
            }
        }
    }
    cur.truncate(next.len());
}

/// TS `updatePlayerInSubteam`
pub fn merge_player_update(
    slot: &mut Option<SessionData>,
    subteam_id: i32,
    index: usize,
    player: &SessionSummoner,
) {
    let Some(cur) = slot.as_mut() else {
        return;
    };
    let Some(st) = cur.subteams.iter_mut().find(|s| s.subteam_id == subteam_id) else {
        return;
    };
    if index >= st.players.len() {
        return;
    }
    let old = &st.players[index];
    if old.summoner.puuid != player.summoner.puuid {
        st.players[index] = player.clone();
        return;
    }
    let mut new = player.clone();
    new.meet_games = old.meet_games.clone();
    new.pre_group_markers = old.pre_group_markers.clone();
    carry_user_tag_if_uncomputed(old, &mut new);
    if new.is_loading && !old.is_loading {
        return;
    }
    if player_signature(&new) == player_signature(old) {
        return;
    }
    // mergePlayerInPlace(old, new, true)：本地两字段已带上，整体覆盖
    st.players[index] = new;
}

/// TS `updatePreGroupMarkers`
pub fn merge_pre_group(slot: &mut Option<SessionData>, markers: &HashMap<String, PreGroupMarker>) {
    let Some(cur) = slot.as_mut() else {
        return;
    };
    for st in &mut cur.subteams {
        for p in &mut st.players {
            if let Some(m) = markers.get(&p.summoner.puuid) {
                if p.pre_group_markers.name != m.name
                    || p.pre_group_markers.marker_type != m.marker_type
                {
                    p.pre_group_markers = m.clone();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_game::synthetic::{game, meet, player, pre_group, session};

    fn loaded(name: &str, puuid: &str, champ: i32) -> SessionSummoner {
        let mut p = player(name, puuid, champ);
        p.match_history.games.games = vec![game(champ, true, (1, 1, 1), 1000, 1000, "单双排位")];
        p.user_tag.recent_data.select_mode_cn = "单双排位".into();
        p
    }

    fn placeholder(puuid: &str, champ: i32) -> SessionSummoner {
        let mut p = player("", puuid, champ);
        p.is_loading = true;
        p
    }

    fn one_team(phase: &str, players: Vec<SessionSummoner>) -> SessionData {
        session(phase, 420, "单双排位", "CLASSIC", 1, vec![(1, players)])
    }

    #[test]
    fn empty_phase_is_ignored_and_last_game_is_kept() {
        let mut slot = None;
        merge_session(
            &mut slot,
            &one_team("EndOfGame", vec![loaded("甲", "p1", 103)]),
            SyncMode::Full,
        );
        merge_session(&mut slot, &SessionData::default(), SyncMode::Full);
        let s = slot.unwrap();
        assert_eq!(s.phase, "EndOfGame");
        assert_eq!(s.subteams[0].players[0].summoner.game_name, "甲");
    }

    #[test]
    fn basic_on_same_puuid_updates_pick_fields_only() {
        let mut slot = None;
        let mut p = loaded("甲", "p1", 103);
        p.assigned_position = "MIDDLE".into();
        merge_session(&mut slot, &one_team("ChampSelect", vec![p]), SyncMode::Full);
        let mut b = placeholder("p1", 238);
        b.pick_state = "locked".into();
        b.summoner.game_name = "甲改".into();
        b.assigned_position = "TOP".into();
        merge_session(
            &mut slot,
            &one_team("ChampSelect", vec![b]),
            SyncMode::Basic,
        );
        let got = &slot.unwrap().subteams[0].players[0];
        assert_eq!(got.champion_id, 238);
        assert_eq!(got.champion_key, "champion_238");
        assert_eq!(got.pick_state, "locked");
        assert_eq!(got.summoner.game_name, "甲改");
        assert_eq!(got.match_history.games.games.len(), 1, "战绩不被占位冲掉");
        assert_eq!(
            got.assigned_position, "MIDDLE",
            "basic 不更新分路（同前端）"
        );
        assert!(!got.is_loading);
    }

    #[test]
    fn basic_with_new_puuid_replaces_and_truncates() {
        let mut slot = None;
        merge_session(
            &mut slot,
            &one_team(
                "ChampSelect",
                vec![loaded("甲", "p1", 103), loaded("乙", "p2", 64)],
            ),
            SyncMode::Full,
        );
        merge_session(
            &mut slot,
            &one_team("ChampSelect", vec![placeholder("p9", 1)]),
            SyncMode::Basic,
        );
        let ps = &slot.unwrap().subteams[0].players;
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0].summoner.puuid, "p9");
    }

    #[test]
    fn full_never_regresses_loaded_player_to_placeholder() {
        let mut slot = None;
        merge_session(
            &mut slot,
            &one_team(
                "InProgress",
                vec![loaded("甲", "p1", 103), loaded("乙", "p2", 64)],
            ),
            SyncMode::Full,
        );
        merge_session(
            &mut slot,
            &one_team(
                "InProgress",
                vec![placeholder("p1", 103), placeholder("p8", 7)],
            ),
            SyncMode::Full,
        );
        let ps = &slot.unwrap().subteams[0].players;
        assert_eq!(ps[0].summoner.game_name, "甲", "同 puuid：加载占位不回退");
        assert_eq!(
            ps[1].summoner.puuid, "p2",
            "换 puuid 但新包是占位：保留旧内容"
        );
    }

    #[test]
    fn autofill_is_removed_even_when_tag_count_stays_the_same() {
        let mut player = loaded("甲", "p1", 103);
        player.user_tag.tag = vec![crate::command::user_tag::RankTag {
            tag_name: "补位".into(),
            tag_desc: String::new(),
            good: false,
        }];
        let mut slot = Some(one_team("ChampSelect", vec![player.clone()]));
        player.user_tag.tag[0].tag_name = "三连败".into();
        merge_player_update(&mut slot, 1, 0, &player);
        assert_eq!(
            slot.unwrap().subteams[0].players[0].user_tag.tag[0].tag_name,
            "三连败"
        );
    }

    #[test]
    fn full_skips_unchanged_signature_and_replaces_changed() {
        let mut slot = None;
        merge_session(
            &mut slot,
            &one_team("InProgress", vec![loaded("甲", "p1", 103)]),
            SyncMode::Full,
        );
        let mut same_sig = loaded("甲二", "p1", 103);
        same_sig.assigned_position = "TOP".into();
        merge_session(
            &mut slot,
            &one_team("InProgress", vec![same_sig]),
            SyncMode::Full,
        );
        assert_eq!(
            slot.as_ref().unwrap().subteams[0].players[0]
                .summoner
                .game_name,
            "甲",
            "签名不含名字：跳过"
        );
        merge_session(
            &mut slot,
            &one_team("InProgress", vec![loaded("甲三", "p1", 238)]),
            SyncMode::Full,
        );
        let p = &slot.unwrap().subteams[0].players[0];
        assert_eq!(
            (p.summoner.game_name.as_str(), p.champion_id),
            ("甲三", 238)
        );
    }

    #[test]
    fn full_carries_computed_user_tag_over_uncomputed() {
        let mut slot = None;
        let mut old = loaded("甲", "p1", 103);
        old.user_tag.recent_data.select_wins = 7;
        merge_session(
            &mut slot,
            &one_team("InProgress", vec![old]),
            SyncMode::Full,
        );
        let mut new = player("甲", "p1", 238);
        new.match_history.games.games = vec![game(238, true, (1, 1, 1), 1, 1, "")];
        merge_session(
            &mut slot,
            &one_team("InProgress", vec![new]),
            SyncMode::Full,
        );
        let p = &slot.unwrap().subteams[0].players[0];
        assert_eq!(p.champion_id, 238);
        assert_eq!(
            p.user_tag.recent_data.select_wins, 7,
            "未计算的新标签不覆盖已计算的"
        );
    }

    #[test]
    fn player_update_keeps_local_fields_and_ignores_unknown_slots() {
        let mut slot = None;
        let mut p = loaded("甲", "p1", 103);
        p.meet_games = vec![meet(true, true)];
        pre_group(&mut p, "组A");
        merge_session(&mut slot, &one_team("InProgress", vec![p]), SyncMode::Full);

        merge_player_update(&mut slot, 1, 0, &loaded("甲", "p1", 238));
        let got = &slot.as_ref().unwrap().subteams[0].players[0];
        assert_eq!(got.champion_id, 238);
        assert_eq!(got.meet_games.len(), 1);
        assert_eq!(got.pre_group_markers.name, "组A");

        merge_player_update(&mut slot, 1, 5, &loaded("乙", "p2", 1));
        merge_player_update(&mut slot, 9, 0, &loaded("乙", "p2", 1));
        assert_eq!(slot.as_ref().unwrap().subteams[0].players.len(), 1);

        merge_player_update(&mut slot, 1, 0, &placeholder("p1", 238));
        assert!(
            !slot.as_ref().unwrap().subteams[0].players[0].is_loading,
            "占位不回退"
        );

        merge_player_update(&mut slot, 1, 0, &loaded("丙", "p3", 64));
        assert_eq!(
            slot.unwrap().subteams[0].players[0].summoner.puuid,
            "p3",
            "换人直接替换"
        );
    }

    #[test]
    fn pre_group_applies_by_puuid() {
        let mut slot = None;
        merge_session(
            &mut slot,
            &one_team(
                "InProgress",
                vec![loaded("甲", "p1", 103), loaded("乙", "p2", 64)],
            ),
            SyncMode::Full,
        );
        let mut m = SessionSummoner::default();
        pre_group(&mut m, "组B");
        merge_pre_group(
            &mut slot,
            &HashMap::from([("p2".to_string(), m.pre_group_markers)]),
        );
        let ps = &slot.unwrap().subteams[0].players;
        assert_eq!(ps[0].pre_group_markers.name, "");
        assert_eq!(ps[1].pre_group_markers.name, "组B");
    }

    #[test]
    fn subteams_follow_next_and_sort_by_id() {
        let mut slot = None;
        let three = session(
            "InProgress",
            1700,
            "斗魂竞技场",
            "CHERRY",
            2,
            vec![
                (2, vec![loaded("a", "a", 1)]),
                (1, vec![loaded("b", "b", 1)]),
                (3, vec![loaded("c", "c", 1)]),
            ],
        );
        merge_session(&mut slot, &three, SyncMode::Full);
        let ids: Vec<i32> = slot
            .as_ref()
            .unwrap()
            .subteams
            .iter()
            .map(|s| s.subteam_id)
            .collect();
        assert_eq!(ids, vec![1, 2, 3]);
        let two = session(
            "InProgress",
            1700,
            "斗魂竞技场",
            "CHERRY",
            2,
            vec![
                (3, vec![loaded("c", "c", 1)]),
                (1, vec![loaded("b", "b", 1)]),
            ],
        );
        merge_session(&mut slot, &two, SyncMode::Full);
        let s = slot.unwrap();
        let ids: Vec<i32> = s.subteams.iter().map(|s| s.subteam_id).collect();
        assert_eq!(ids, vec![1, 3]);
        assert!(s.is_multi_team);
        assert_eq!(s.my_subteam_id, 2);
    }

    #[test]
    fn signature_uses_js_number_format() {
        let mut p = loaded("甲", "p1", 103);
        p.user_tag.recent_data.kda = 3.0;
        assert!(
            player_signature(&p).contains("|3|"),
            "{}",
            player_signature(&p)
        );
    }

    /// 全局镜像入口（session.rs 推送点实际调用的函数）：镜像与随后推给前端的载荷一致。
    /// 碰全局镜像的测试一律先拿 `test_guard()`。
    #[test]
    fn global_entry_points_keep_snapshot_in_sync_with_emitted_payload() {
        let _g = test_guard();
        let basic = one_team("ChampSelect", vec![placeholder("g1", 103)]);
        apply_session(&basic, SyncMode::Basic);
        let snap = snapshot().expect("basic 之后应有镜像");
        assert_eq!(
            serde_json::to_value(&snap).unwrap(),
            serde_json::to_value(&basic).unwrap()
        );

        apply_player_update(1, 0, &loaded("甲", "g1", 103));
        assert_eq!(
            snapshot().unwrap().subteams[0].players[0]
                .summoner
                .game_name,
            "甲"
        );

        let mut m = SessionSummoner::default();
        pre_group(&mut m, "组G");
        apply_pre_group(&HashMap::from([("g1".to_string(), m.pre_group_markers)]));
        assert_eq!(
            snapshot().unwrap().subteams[0].players[0]
                .pre_group_markers
                .name,
            "组G"
        );

        apply_session(&SessionData::default(), SyncMode::Full);
        assert_eq!(
            snapshot().unwrap().phase,
            "ChampSelect",
            "空 phase 不清镜像"
        );
    }

    #[test]
    fn champ_select_transition_clears_mirror() {
        let mut slot = None;
        merge_session(
            &mut slot,
            &one_team("EndOfGame", vec![loaded("旧", "o1", 1)]),
            SyncMode::Full,
        );
        let mut last = String::from("EndOfGame");
        merge_monitor_phase(&mut slot, &mut last, "ChampSelect");
        assert!(slot.is_none(), "清场后不再返回上一局");
        assert_eq!(last, "ChampSelect");
    }

    #[test]
    fn other_transitions_do_not_clear_mirror() {
        let mut slot = None;
        merge_session(
            &mut slot,
            &one_team("EndOfGame", vec![loaded("旧", "o1", 1)]),
            SyncMode::Full,
        );
        let mut last = String::new();
        for ph in ["Lobby", "InProgress", "", "EndOfGame"] {
            merge_monitor_phase(&mut slot, &mut last, ph);
            assert!(slot.is_some(), "{ph}");
        }
        // 选人数据已先行到达（镜像 phase 已是 ChampSelect）：不清
        let mut early = None;
        merge_session(
            &mut early,
            &one_team("ChampSelect", vec![loaded("新", "n1", 1)]),
            SyncMode::Basic,
        );
        let mut last = String::from("Lobby");
        merge_monitor_phase(&mut early, &mut last, "ChampSelect");
        assert!(early.is_some());
        // lastMonitorPhase 已是 ChampSelect：重复事件不再清
        merge_session(
            &mut slot,
            &one_team("EndOfGame", vec![loaded("旧", "o1", 1)]),
            SyncMode::Full,
        );
        let mut last = String::from("ChampSelect");
        merge_monitor_phase(&mut slot, &mut last, "ChampSelect");
        assert!(slot.is_some());
    }

    #[test]
    fn old_game_then_reset_then_new_basic_gives_new_game_only() {
        let mut slot = None;
        let two = session(
            "EndOfGame",
            420,
            "单双排位",
            "CLASSIC",
            1,
            vec![
                (1, vec![loaded("旧甲", "o1", 1)]),
                (2, vec![loaded("旧敌", "o2", 2)]),
            ],
        );
        merge_session(&mut slot, &two, SyncMode::Full);
        let mut last = String::from("EndOfGame");
        merge_monitor_phase(&mut slot, &mut last, "ChampSelect");
        assert!(slot.is_none());
        merge_session(
            &mut slot,
            &one_team("ChampSelect", vec![placeholder("n1", 5)]),
            SyncMode::Basic,
        );
        let s = slot.unwrap();
        assert_eq!(s.phase, "ChampSelect");
        assert_eq!(s.subteams.len(), 1, "上一局敌方小队不残留");
        assert_eq!(s.subteams[0].players.len(), 1);
        assert_eq!(s.subteams[0].players[0].summoner.puuid, "n1");
    }

    #[test]
    fn global_monitor_phase_wrapper_resets_and_tracks_last_phase() {
        let _g = test_guard();
        apply_session(
            &one_team("EndOfGame", vec![loaded("旧", "w1", 1)]),
            SyncMode::Full,
        );
        apply_monitor_phase(Some("Lobby"));
        assert!(snapshot().is_some());
        apply_monitor_phase(Some("ChampSelect"));
        assert!(snapshot().is_none(), "进入选人清场");
        // 同一阶段重复事件：lastMonitorPhase 已是 ChampSelect，不再清
        apply_session(
            &one_team("EndOfGame", vec![loaded("旧", "w1", 1)]),
            SyncMode::Full,
        );
        apply_monitor_phase(Some("ChampSelect"));
        assert!(snapshot().is_some());
        // None 视为空串并更新 lastMonitorPhase，之后再入选人会清
        apply_monitor_phase(None);
        apply_monitor_phase(Some("ChampSelect"));
        assert!(snapshot().is_none());
    }

    /// 在 `src` 里逐个找 `.emit("<event>"`，要求其前 8 行（rustfmt 可能把调用拆成多行）（含本行）内出现 `needle`；
    /// 带 `mirror-exempt` 标记注释的放行。返回 (已挂钩数, 被豁免数)。
    fn check_hooks(src: &str, event: &str, needle: &str) -> (usize, usize) {
        let lines: Vec<&str> = src.lines().collect();
        let pat = format!(".emit(\"{event}\"");
        let (mut hooked, mut exempt) = (0, 0);
        for (i, l) in lines.iter().enumerate() {
            if !l.contains(&pat) {
                continue;
            }
            let window = &lines[i.saturating_sub(8)..=i];
            if window.iter().any(|w| w.contains("mirror-exempt")) {
                exempt += 1;
            } else if window.iter().any(|w| w.contains(needle)) {
                hooked += 1;
            } else {
                panic!("第 {} 行 emit {event} 之前缺少 {needle}", i + 1);
            }
        }
        (hooked, exempt)
    }

    #[test]
    fn every_session_emit_is_preceded_by_its_mirror_hook() {
        let src = include_str!("session.rs");
        assert_eq!(
            check_hooks(src, "session-basic-info", "session_mirror::apply_session("),
            (1, 0)
        );
        assert_eq!(
            check_hooks(src, "session-complete", "session_mirror::apply_session("),
            (1, 1),
            "session-complete：1 处挂钩 + 1 处空 phase 豁免"
        );
        assert_eq!(
            check_hooks(
                src,
                "session-player-update",
                "session_mirror::apply_player_update("
            ),
            (2, 0)
        );
        assert_eq!(
            check_hooks(src, "session-pre-group", "session_mirror::apply_pre_group("),
            (1, 0)
        );
        assert_eq!(src.matches("mirror-exempt").count(), 1, "豁免只允许一处");
    }

    #[test]
    fn game_state_changed_emit_is_preceded_by_monitor_hook() {
        let src = include_str!("../game_state_monitor.rs");
        assert_eq!(
            check_hooks(
                src,
                "game-state-changed",
                "session_mirror::apply_monitor_phase("
            ),
            (1, 0)
        );
        assert_eq!(src.matches("mirror-exempt").count(), 0);
    }
}
