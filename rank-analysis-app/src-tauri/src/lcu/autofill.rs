use crate::constant::game::{
    CHAMPSELECT, GAMESTART, INPROGRESS, MATCHMAKING, QUEUE_FLEX, QUEUE_SOLO_5X5, READYCHECK,
    RECONNECT,
};
use crate::lcu::api::session::Session;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

pub(crate) fn tracker() -> MutexGuard<'static, Tracker> {
    static TRACKER: LazyLock<Mutex<Tracker>> = LazyLock::new(Default::default);
    TRACKER.lock().unwrap_or_else(|err| err.into_inner())
}

fn lane(value: &str) -> Option<&'static str> {
    ["TOP", "JUNGLE", "MIDDLE", "BOTTOM", "UTILITY"]
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(value))
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Stage {
    #[default]
    Lobby,
    Ready,
    ReadyAfterDelete,
    Draft(i64),
}

struct Assignment {
    initial: &'static str,
    confirmed: bool,
}

#[derive(Default)]
pub(crate) struct Tracker {
    queue: i32,
    preferences: HashMap<String, (&'static str, &'static str)>,
    stage: Stage,
    filled: HashMap<String, Assignment>,
}

impl Tracker {
    pub(crate) fn reconnect(&mut self) {
        if matches!(self.stage, Stage::Draft(_)) {
            for assignment in self.filled.values_mut() {
                assignment.confirmed = false;
            }
        } else {
            *self = Self::default();
        }
    }

    pub(crate) fn observe(&mut self, uri: &str, event: &Value) {
        let data = &event["data"];
        match uri {
            "/lol-gameflow/v1/gameflow-phase" => match data.as_str().unwrap_or_default() {
                READYCHECK => {
                    if self.stage == Stage::Lobby && !self.preferences.is_empty() {
                        self.stage = Stage::Ready;
                    }
                }
                MATCHMAKING if matches!(self.stage, Stage::Lobby | Stage::Ready) => {
                    self.stage = Stage::Lobby;
                }
                CHAMPSELECT => {}
                GAMESTART | INPROGRESS if matches!(self.stage, Stage::Draft(_)) => {}
                RECONNECT => self.reconnect(),
                _ => *self = Self::default(),
            },
            "/lol-lobby/v2/lobby" if !matches!(self.stage, Stage::Draft(_)) => {
                if event["eventType"] == "Delete" {
                    if self.stage == Stage::Ready {
                        self.stage = Stage::ReadyAfterDelete;
                    } else {
                        *self = Self::default();
                    }
                } else {
                    if self.stage == Stage::ReadyAfterDelete || event["eventType"] == "Create" {
                        self.stage = Stage::Lobby;
                    }
                    self.read_lobby(data);
                }
            }
            "/lol-champ-select/v1/session" => {
                if matches!(self.stage, Stage::Draft(_)) {
                    if event["eventType"] != "Delete" {
                        self.verify_draft(data);
                    }
                } else {
                    self.start_game(data, event["eventType"] == "Create");
                }
            }
            _ => {}
        }
    }

    fn read_lobby(&mut self, data: &Value) {
        self.preferences.clear();
        let config = &data["gameConfig"];
        self.queue = config["queueId"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .unwrap_or_default();
        if !matches!(self.queue, QUEUE_SOLO_5X5 | QUEUE_FLEX)
            || config["isCustom"] == true
            || config["showPositionSelector"] == false
        {
            return;
        }
        let local = &data["localMember"];
        if local["puuid"]
            .as_str()
            .is_none_or(|id| id.trim().is_empty())
        {
            return;
        }
        let others = data["members"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|member| member["puuid"] != local["puuid"]);
        for member in others.chain(std::iter::once(local)) {
            let Some(puuid) = member["puuid"].as_str().filter(|id| !id.trim().is_empty()) else {
                continue;
            };
            let first = member["firstPositionPreference"].as_str().and_then(lane);
            let second = member["secondPositionPreference"].as_str().and_then(lane);
            if let (Some(first), Some(second)) = (first, second) {
                if first != second {
                    self.preferences.insert(puuid.to_owned(), (first, second));
                }
            }
        }
    }

    fn start_game(&mut self, data: &Value, created: bool) {
        let preferences = std::mem::take(&mut self.preferences);
        let ready = matches!(self.stage, Stage::Ready | Stage::ReadyAfterDelete);
        let game_id = data["gameId"].as_i64().unwrap_or_default();
        self.stage = Stage::Draft(game_id);
        if !created
            || !ready
            || game_id <= 0
            || data["isCustomGame"] == true
            || data["isSpectating"] == true
        {
            return;
        }
        for player in data["myTeam"].as_array().into_iter().flatten() {
            let Some(puuid) = player["puuid"].as_str() else {
                continue;
            };
            let Some(&(first, second)) = preferences.get(puuid) else {
                continue;
            };
            if let Some(position) = player["assignedPosition"].as_str().and_then(lane) {
                if position != first && position != second {
                    self.filled.insert(
                        puuid.to_owned(),
                        Assignment {
                            initial: position,
                            confirmed: true,
                        },
                    );
                }
            }
        }
    }

    fn verify_draft(&mut self, data: &Value) {
        let Some(game_id) = data["gameId"].as_i64().filter(|id| *id > 0) else {
            self.reconnect();
            return;
        };
        if self.stage != Stage::Draft(game_id)
            || data["isCustomGame"] == true
            || data["isSpectating"] == true
        {
            self.filled.clear();
            return;
        }
        self.verify_positions(|puuid| {
            let player = data["myTeam"]
                .as_array()?
                .iter()
                .find(|player| player["puuid"] == puuid)?;
            lane(player["assignedPosition"].as_str()?)
        });
    }

    pub(crate) fn verify_gameflow(&mut self, session: &Session) {
        let data = &session.game_data;
        if session.phase != INPROGRESS
            || self.stage != Stage::Draft(data.game_id)
            || data.queue.id != self.queue
            || data.is_custom_game
            || data.queue.game_mode != "CLASSIC"
        {
            return;
        }
        self.verify_positions(|puuid| {
            let player = data
                .team_one
                .iter()
                .chain(&data.team_two)
                .find(|player| player.puuid == puuid)?;
            lane(&player.selected_position)
        });
    }

    fn verify_positions(&mut self, current: impl Fn(&str) -> Option<&'static str>) {
        self.filled.retain(|puuid, assignment| {
            let position = current(puuid);
            assignment.confirmed = position == Some(assignment.initial);
            position.is_none() || assignment.confirmed
        });
    }

    pub(crate) fn is_filled(&self, game_id: i64, queue: i32, puuid: &str, current: &str) -> bool {
        self.stage == Stage::Draft(game_id)
            && self.queue == queue
            && self.filled.get(puuid).is_some_and(|assignment| {
                assignment.confirmed && assignment.initial.eq_ignore_ascii_case(current)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LOBBY: &str = "/lol-lobby/v2/lobby";
    const PHASE: &str = "/lol-gameflow/v1/gameflow-phase";
    const SELECT: &str = "/lol-champ-select/v1/session";

    fn lobby(queue: i32, first: &str, second: &str) -> Value {
        json!({"eventType": "Update", "data": {
            "gameConfig": {"queueId": queue, "isCustom": false, "showPositionSelector": true},
            "localMember": {"puuid": "self", "firstPositionPreference": "TOP", "secondPositionPreference": "JUNGLE"},
            "members": [{"puuid": "ally", "firstPositionPreference": first,
                "secondPositionPreference": second, "autoFillEligible": true}]
        }})
    }

    fn draft(event: &str, position: &str) -> Value {
        json!({"eventType": event, "data": {"gameId": 42, "myTeam": [
            {"puuid": "ally", "assignedPosition": position},
            {"puuid": "stranger", "assignedPosition": "utility"}
        ]}})
    }

    fn ready(lobby: Value) -> Tracker {
        let mut tracker = Tracker::default();
        tracker.observe(LOBBY, &lobby);
        tracker.observe(PHASE, &json!({"data": MATCHMAKING}));
        tracker.observe(PHASE, &json!({"data": READYCHECK}));
        tracker
    }

    #[test]
    fn autofill_follows_only_the_same_player_game_queue_and_lane() {
        for queue in [QUEUE_SOLO_5X5, QUEUE_FLEX] {
            let mut tracker = ready(lobby(queue, "TOP", "middle"));
            tracker.observe(LOBBY, &json!({"eventType": "Delete"}));
            tracker.observe(SELECT, &draft("Create", "utility"));
            tracker.observe(PHASE, &json!({"data": CHAMPSELECT}));
            assert!(tracker.is_filled(42, queue, "ally", "utility"));
            assert!(!tracker.is_filled(42, queue, "stranger", "utility"));
            assert!(!tracker.is_filled(42, queue, "ally", ""));
            assert!(!tracker.is_filled(42, queue, "ally", "jungle"));
            assert!(!tracker.is_filled(43, queue, "ally", "utility"));
            assert!(!tracker.is_filled(42, 450, "ally", "utility"));
            tracker.observe(PHASE, &json!({"data": INPROGRESS}));
            assert!(tracker.is_filled(42, queue, "ally", "UTILITY"));
            tracker.observe(PHASE, &json!({"data": "Lobby"}));
            assert!(!tracker.is_filled(42, queue, "ally", "UTILITY"));
        }
    }

    #[test]
    fn unidentified_local_fill_cannot_fall_back_to_stale_roster_preferences() {
        for local in [
            Value::Null,
            json!({"firstPositionPreference": "FILL"}),
            json!({"puuid": "", "firstPositionPreference": "FILL"}),
            json!({"puuid": "  ", "firstPositionPreference": "FILL"}),
        ] {
            let mut data = lobby(420, "TOP", "MIDDLE");
            data["data"]["localMember"] = local;
            let mut tracker = ready(data);
            tracker.observe(SELECT, &draft("Create", "utility"));
            assert!(!tracker.is_filled(42, 420, "ally", "utility"));
        }
    }

    #[test]
    fn late_ready_check_cannot_rearm_a_draft_first_seen_as_update() {
        let mut tracker = Tracker::default();
        tracker.observe(LOBBY, &lobby(420, "TOP", "MIDDLE"));
        tracker.observe(PHASE, &json!({"data": MATCHMAKING}));
        tracker.observe(SELECT, &draft("Update", "top"));
        tracker.observe(PHASE, &json!({"data": READYCHECK}));
        tracker.observe(SELECT, &draft("Create", "utility"));
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
    }

    #[test]
    fn deleted_lobby_preferences_do_not_survive_requeue() {
        let mut tracker = ready(lobby(420, "TOP", "MIDDLE"));
        tracker.observe(LOBBY, &json!({"eventType": "Delete"}));
        tracker.observe(PHASE, &json!({"data": MATCHMAKING}));
        tracker.observe(PHASE, &json!({"data": READYCHECK}));
        tracker.observe(SELECT, &draft("Create", "utility"));
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
    }

    #[test]
    fn requeue_with_fresh_lobby_accepts_phase_before_create_and_only_new_preferences() {
        for (position, expected) in [("utility", false), ("top", true)] {
            let mut tracker = ready(lobby(420, "TOP", "MIDDLE"));
            tracker.observe(LOBBY, &json!({"eventType": "Delete"}));
            tracker.observe(PHASE, &json!({"data": MATCHMAKING}));
            tracker.observe(LOBBY, &lobby(420, "UTILITY", "JUNGLE"));
            tracker.observe(PHASE, &json!({"data": READYCHECK}));
            tracker.observe(PHASE, &json!({"data": CHAMPSELECT}));
            tracker.observe(LOBBY, &json!({"eventType": "Delete"}));
            tracker.observe(SELECT, &draft("Create", position));
            assert_eq!(tracker.is_filled(42, 420, "ally", position), expected);
        }
    }

    #[test]
    fn only_a_trusted_initial_assignment_can_resume_after_a_gap() {
        let mut tracker = ready(lobby(420, "TOP", "MIDDLE"));
        tracker.observe(SELECT, &draft("Create", "utility"));
        tracker.reconnect();
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
        let mut other = draft("Update", "utility");
        other["data"]["myTeam"][0]["puuid"] = json!("other");
        tracker.observe(SELECT, &other);
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
        assert!(!tracker.is_filled(42, 420, "other", "utility"));
        tracker.observe(SELECT, &draft("Update", "utility"));
        assert!(tracker.is_filled(42, 420, "ally", "utility"));
        tracker.observe(SELECT, &draft("Update", ""));
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
        tracker.observe(SELECT, &draft("Update", "UTILITY"));
        assert!(tracker.is_filled(42, 420, "ally", "utility"));
        tracker.observe(SELECT, &draft("Update", "jungle"));
        tracker.reconnect();
        tracker.observe(SELECT, &draft("Create", "utility"));
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
    }

    #[test]
    fn reconnect_or_replayed_create_never_supplies_missing_initial_evidence() {
        for original in ["", "top", "middle"] {
            let mut tracker = ready(lobby(420, "TOP", "MIDDLE"));
            tracker.observe(SELECT, &draft("Create", original));
            tracker.reconnect();
            tracker.observe(PHASE, &json!({"data": READYCHECK}));
            tracker.observe(SELECT, &draft("Create", "utility"));
            tracker.observe(SELECT, &draft("Update", "utility"));
            assert!(!tracker.is_filled(42, 420, "ally", "utility"));
        }
        let mut tracker = ready(lobby(420, "TOP", "MIDDLE"));
        tracker.reconnect();
        tracker.observe(SELECT, &draft("Create", "utility"));
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
    }

    #[test]
    fn gameflow_can_reconfirm_but_not_create_or_transfer_an_assignment() {
        let mut session: Session = serde_json::from_value(json!({
            "phase": INPROGRESS, "gameData": {
                "gameId": 42, "isCustomGame": false,
                "queue": {"id": 420, "type": "RANKED_SOLO_5x5", "gameMode": "CLASSIC"},
                "teamOne": [], "teamTwo": [{"puuid": "ally", "championId": 1, "selectedPosition": "UTILITY"}]
            }
        })).unwrap();
        let mut tracker = ready(lobby(420, "TOP", "MIDDLE"));
        tracker.verify_gameflow(&session);
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
        tracker.observe(SELECT, &draft("Create", "utility"));
        tracker.observe(PHASE, &json!({"data": RECONNECT}));
        session.game_data.game_id = 43;
        tracker.verify_gameflow(&session);
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
        session.game_data.game_id = 42;
        session.game_data.queue.id = 440;
        tracker.verify_gameflow(&session);
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
        session.game_data.queue.id = 420;
        tracker.verify_gameflow(&session);
        assert!(tracker.is_filled(42, 420, "ally", "utility"));
        session.game_data.team_two[0].selected_position = "TOP".into();
        tracker.verify_gameflow(&session);
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));
    }

    #[test]
    fn local_member_preferences_take_precedence_over_the_roster() {
        let mut data = lobby(420, "TOP", "MIDDLE");
        data["data"]["localMember"] = data["data"]["members"][0].clone();
        data["data"]["localMember"]["firstPositionPreference"] = json!("FILL");
        let mut tracker = ready(data.clone());
        tracker.observe(SELECT, &draft("Create", "utility"));
        assert!(!tracker.is_filled(42, 420, "ally", "utility"));

        data["data"]["members"] = json!([]);
        data["data"]["localMember"]["firstPositionPreference"] = json!("TOP");
        let mut tracker = ready(data);
        tracker.observe(SELECT, &draft("Create", "utility"));
        assert!(tracker.is_filled(42, 420, "ally", "utility"));
    }

    #[test]
    fn changed_or_missing_draft_lane_invalidates_even_a_cached_initial_lane() {
        for current in ["top", "jungle", ""] {
            let mut tracker = ready(lobby(420, "TOP", "MIDDLE"));
            tracker.observe(SELECT, &draft("Create", "utility"));
            tracker.observe(SELECT, &draft("Update", "UTILITY"));
            assert!(tracker.is_filled(42, 420, "ally", "utility"));
            tracker.observe(SELECT, &draft("Update", current));
            assert!(!tracker.is_filled(42, 420, "ally", "utility"));
            assert!(!tracker.is_filled(42, 420, "ally", current));
        }
    }

    #[test]
    fn normal_choices_and_later_swaps_never_create_autofill() {
        for original in ["top", "MIDDLE", "", "NONE", "FILL", "unknown"] {
            let mut tracker = ready(lobby(420, "TOP", "MIDDLE"));
            tracker.observe(SELECT, &draft("Create", original));
            assert!(!tracker.is_filled(42, 420, "ally", original));
            tracker.observe(SELECT, &draft("Update", "jungle"));
            assert!(!tracker.is_filled(42, 420, "ally", "jungle"));
        }
    }

    #[test]
    fn no_autofill_for_voluntary_fill_incomplete_preferences_or_other_modes() {
        for (queue, first, second) in [
            (420, "FILL", "TOP"),
            (420, "TOP", "FILL"),
            (440, "", "TOP"),
            (440, "TOP", "NONE"),
            (420, "TOP", "TOP"),
            (420, "unknown", "TOP"),
            (450, "TOP", "MIDDLE"),
            (1700, "TOP", "MIDDLE"),
            (0, "TOP", "MIDDLE"),
        ] {
            let mut tracker = ready(lobby(queue, first, second));
            tracker.observe(SELECT, &draft("Create", "jungle"));
            assert!(!tracker.is_filled(42, queue, "ally", "jungle"));
        }
    }

    #[test]
    fn missing_or_superseded_evidence_is_not_reconstructed() {
        let initial = lobby(420, "TOP", "MIDDLE");
        let mut tracker = ready(initial.clone());
        tracker.observe(SELECT, &draft("Update", "jungle"));
        assert!(!tracker.is_filled(42, 420, "ally", "jungle"));
        tracker.observe(SELECT, &draft("Create", "jungle"));
        assert!(!tracker.is_filled(42, 420, "ally", "jungle"));

        let mut tracker = ready(initial.clone());
        tracker.observe(LOBBY, &lobby(420, "TOP", "FILL"));
        tracker.observe(SELECT, &draft("Create", "jungle"));
        assert!(!tracker.is_filled(42, 420, "ally", "jungle"));

        let mut tracker = ready(initial);
        let mut missing = draft("Create", "jungle");
        missing["data"]["gameId"] = Value::Null;
        tracker.observe(SELECT, &missing);
        assert!(!tracker.is_filled(0, 420, "ally", "jungle"));
        tracker.observe(PHASE, &json!({"data": READYCHECK}));
        tracker.observe(SELECT, &draft("Create", "jungle"));
        assert!(!tracker.is_filled(42, 420, "ally", "jungle"));
    }
}
