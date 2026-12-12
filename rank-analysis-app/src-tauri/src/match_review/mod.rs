use crate::ai_review::{
    io::AppBackend,
    prompt::{
        attribution::{build_scored_attribution, position_str},
        plain_score::death_plain,
    },
    ReviewBackend, TimelineStatus,
};
use crate::lcu::api::timeline::{ItemKind, SlimEvent, SlimTimeline};
use crate::match_analysis::{
    analyze, from_lcu,
    input::LcuGame,
    js::js_to_fixed,
    position::*,
    scoring::{
        baseline::{baseline_queue, DEFAULT_SCORING_DATA},
        death_attribution::DeathKind,
    },
    timeline::{
        geometry::fmt_time,
        item::{completed_builds, median_or_null},
        labels::{monster_label, side_label, zone_of},
        lane::lane_opponent,
        CardInput, CardKind, TimelineCard,
    },
    MatchAnalysis, MatchInput, NameTable,
};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;
mod copy;
mod facts;
pub mod rebuttal;

struct Entry {
    fingerprint: u64,
    id: String,
    response: OnceCell<Value>,
}
static CACHE: Mutex<VecDeque<Arc<Entry>>> = Mutex::new(VecDeque::new());

fn entry(fingerprint: u64) -> Arc<Entry> {
    let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    let hit = cache
        .iter()
        .position(|item| item.fingerprint == fingerprint)
        .and_then(|index| cache.remove(index));
    let item = hit.unwrap_or_else(|| {
        Arc::new(Entry {
            fingerprint,
            id: uuid::Uuid::new_v4().to_string(),
            response: OnceCell::new(),
        })
    });
    cache.push_front(item.clone());
    cache.truncate(30);
    item
}

fn self_position(game: &LcuGame) -> TeamPosition {
    let Some(me) = game.participants.first() else {
        return TeamPosition::Unknown;
    };
    if let Some(detail) = &game.game_detail {
        let team: Vec<_> = detail
            .participants
            .iter()
            .filter(|player| player.team_id == me.team_id)
            .map(|player| PositionAssignInput {
                champion_id: player.champion_id,
                spell_ids: vec![player.spell1_id, player.spell2_id],
                minions_killed: player.stats.total_minions_killed,
                jungle_minions_killed: player.stats.neutral_minions_killed,
                participant_id: Some(player.participant_id),
            })
            .collect();
        if let Some(index) = team
            .iter()
            .position(|player| player.champion_id == me.champion_id)
        {
            return assign_team_positions(&team, Some(game.queue_id))[index];
        }
    }
    infer_team_position(&PositionInferInput {
        team_position: "",
        spell_ids: &[me.spell1_id, me.spell2_id],
        champion_id: me.champion_id,
    })
}

#[tauri::command]
pub fn review_model_version(app: tauri::AppHandle) -> String {
    let built = DEFAULT_SCORING_DATA.baseline.meta["builtAt"]
        .as_str()
        .unwrap_or("unknown");
    format!("{built}@{}", app.package_info().version)
}

#[tauri::command]
pub fn infer_positions(games: Vec<LcuGame>) -> Vec<TeamPosition> {
    games.iter().map(self_position).collect()
}

fn side(team: i64) -> &'static str {
    if team == 100 {
        "blue"
    } else {
        "red"
    }
}

fn matchup(analysis: &MatchAnalysis) -> Value {
    let snapshot = &analysis.snapshot;
    let players = &snapshot.players;
    if snapshot.mode_context.has_lanes {
        let mut rows = vec![];
        for (pos, cn) in [
            ("TOP", "上"),
            ("JUNGLE", "野"),
            ("MIDDLE", "中"),
            ("BOTTOM", "下"),
            ("UTILITY", "辅"),
        ] {
            let at = |team| {
                players
                    .iter()
                    .filter(|player| {
                        player.team_id == team && position_str(player.team_position) == pos
                    })
                    .map(|player| player.participant_id)
                    .collect::<Vec<_>>()
            };
            let (blue, red) = (at(100), at(200));
            let ([blue], [red]) = (blue.as_slice(), red.as_slice()) else {
                break;
            };
            let diff = analysis
                .timeline
                .as_ref()
                .and_then(|tl| tl.metrics.get(blue)?.gold_diff14);
            rows.push(json!({"position":pos,"posCn":cn,"blue":blue,"red":red,"goldDiff14":diff}));
        }
        if rows.len() == 5 {
            return json!({"kind":"lanes","rows":rows});
        }
    }
    let totals: BTreeMap<_, _> = analysis
        .scores
        .iter()
        .map(|score| (score.participant_id, score.total))
        .collect();
    let teams: Vec<_> = players
        .iter()
        .map(|player| player.team_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|team| {
            let mut ids: Vec<_> = players
                .iter()
                .filter(|player| player.team_id == team)
                .map(|player| player.participant_id)
                .collect();
            ids.sort_by(|left, right| {
                totals
                    .get(right)
                    .unwrap_or(&0.)
                    .total_cmp(totals.get(left).unwrap_or(&0.))
                    .then(left.cmp(right))
            });
            json!({"teamId":team,"side":side(team),"players":ids})
        })
        .collect();
    json!({"kind":"teams","teams":teams})
}

fn curve(tl: &SlimTimeline, analysis: &MatchAnalysis, cards: &[TimelineCard]) -> Value {
    let snapshot = &analysis.snapshot;
    let teams: BTreeMap<_, _> = snapshot
        .players
        .iter()
        .map(|player| (player.participant_id, player.team_id))
        .collect();
    let mut max_abs = 1000;
    let points: Vec<_> = tl
        .frames
        .iter()
        .map(|frame| {
            let diff: i64 = frame
                .players
                .iter()
                .map(|player| {
                    if teams.get(&player.participant_id) == Some(&100) {
                        player.total_gold
                    } else {
                        -player.total_gold
                    }
                })
                .sum();
            max_abs = max_abs.max(diff.abs());
            json!({"minute":frame.timestamp as f64/60000.,"diff":diff})
        })
        .collect();
    let mut markers: Vec<_> = cards
        .iter()
        .filter(|card| card.kind == CardKind::Fight)
        .map(|card| {
            let mut lines = card.text.split('｜');
            let title = lines.next();
            json!({
                "kind": "fight",
                "id": card.id,
                "minute": card.minute,
                "title": title,
                "lines": lines.collect::<Vec<_>>()
            })
        })
        .collect();
    let mut count = 0;
    for event in &tl.events {
        if let SlimEvent::EliteMonsterKill {
            timestamp,
            killer_team_id,
            monster_type,
            monster_sub_type,
            ..
        } = event
        {
            count += 1;
            markers.push(json!({
                "kind": "objective",
                "id": format!("O{count}"),
                "minute": *timestamp as f64/60000.,
                "side": side(*killer_team_id),
                "monster": monster_type,
                "subType": monster_sub_type,
                "title": format!("{} {}拿下{}",fmt_time(*timestamp as f64),side_label(*killer_team_id),monster_label(monster_type))
            }));
        }
    }
    markers.sort_by(|left, right| {
        left["minute"]
            .as_f64()
            .partial_cmp(&right["minute"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let wp = tl
        .win_probability
        .as_ref()
        .filter(|wp| {
            snapshot.mode_context.has_lanes
                && !matches!(snapshot.queue_id, 480 | 490)
                && !wp.blue.is_empty()
        })
        .map(|wp| {
            json!({
                "points": wp.blue.iter().enumerate().map(|(index, prob)| {
                    json!({"minute": index + 1, "p": prob})
                }).collect::<Vec<_>>(),
                "turns": wp.turning_points
            })
        });
    let end = (snapshot.duration_seconds as f64 / 60.).max(
        tl.frames
            .last()
            .map_or(0., |frame| frame.timestamp as f64 / 60000.),
    );
    json!({
        "points": points,
        "markers": markers,
        "maxAbs": max_abs,
        "endMinute": end,
        "winProb": wp,
        "mySide": snapshot.players.iter().find(|player|player.is_me).map(|player|side(player.team_id))
    })
}

fn build(input: &MatchInput) -> Result<Value, String> {
    let analysis = analyze(input);
    let snapshot = &analysis.snapshot;
    let roster = &snapshot.players;
    let me = roster
        .iter()
        .find(|player| player.is_me)
        .or_else(|| roster.first())
        .ok_or("对局没有玩家数据")?;
    let attr = build_scored_attribution(&analysis, &DEFAULT_SCORING_DATA);
    let briefs = attr.scores.ok_or("对局缺少评分")?;
    let cards = analysis
        .timeline
        .as_ref()
        .map_or(&[][..], |tl| tl.cards.as_slice());
    let tl = input
        .timeline
        .as_ref()
        .filter(|_| analysis.timeline.is_some());
    let card_input = tl.map(|timeline| CardInput::from_snapshot(timeline, snapshot));
    let mut items = BTreeMap::new();
    let mut first = BTreeMap::new();
    if let Some(data) = &card_input {
        for (pid, buys) in completed_builds(data) {
            let marks: Vec<_> = buys
                .iter()
                .filter_map(|buy| {
                    let meta = data.tl.items.get(&buy.item_id)?;
                    let kind = if meta.kind == ItemKind::Boots {
                        "boots"
                    } else {
                        first.entry(pid).or_insert(buy.ts as f64);
                        "legendary"
                    };
                    Some(json!({
                        "itemId": buy.item_id,
                        "name": meta.name,
                        "kind": kind,
                        "ms": buy.ts,
                        "time": fmt_time(buy.ts as f64)
                    }))
                })
                .collect();
            items.insert(pid, marks);
        }
    }
    let median = median_or_null(&first.values().copied().collect::<Vec<_>>());
    let lanes = snapshot.mode_context.has_lanes;
    let baseline = baseline_queue(snapshot.queue_id).is_some();
    let champ = |pid: i64| {
        roster
            .iter()
            .find(|player| player.participant_id == pid)
            .map(|player| player.champion.as_str())
    };
    let lane_roster: Vec<_> = roster
        .iter()
        .map(crate::match_analysis::timeline::RosterPlayer::from)
        .collect();
    let mut players = BTreeMap::new();
    for player in roster {
        let pid = player.participant_id;
        let brief = briefs.get(&pid).ok_or("缺少玩家评分")?;
        let score = analysis
            .scores
            .iter()
            .find(|score| score.participant_id == pid)
            .ok_or("缺少玩家分项")?;
        let opp = lane_opponent(&lane_roster, pid)
            .filter(|_| lanes)
            .map(|other| other.participant_id);
        let mut flags = vec![];
        if cards.iter().any(|card| {
            card.kind == CardKind::Skill && card.weight == 1. && card.subjects.first() == Some(&pid)
        }) {
            flags.push("大招晚点".to_owned())
        }
        let reference = if lanes {
            opp.and_then(|id| first.get(&id).copied())
        } else {
            median
        };
        if let (Some(mine), Some(other)) = (first.get(&pid), reference) {
            let gap = (mine - other) / 60000.;
            if gap >= 2. {
                flags.push(format!(
                    "第一件传说装比{}晚 {} 分钟",
                    if lanes { "对位" } else { "全场中位" },
                    js_to_fixed(gap, 1)
                ))
            }
        }
        let mut counts = BTreeMap::from([
            ("self", 0),
            ("partial", 0),
            ("excused", 0),
            ("fight", 0),
            ("other", 0),
        ]);
        let deaths = if let (Some(timeline), Some(list)) = (tl, score.deaths.as_ref()) {
            let mut views = Vec::with_capacity(list.len());
            for (index, death) in list.iter().enumerate() {
                let resp = match death.kind {
                    DeathKind::Solo | DeathKind::Isolated => "self",
                    DeathKind::Ganked => "partial",
                    DeathKind::Collapse => "excused",
                    DeathKind::Fight => "fight",
                    DeathKind::Other => "other",
                };
                *counts.entry(resp).or_default() += 1;
                let event = timeline.events.iter().find(|event| {
                    matches!(event,SlimEvent::ChampionKill{timestamp,victim_id,..}
                        if *timestamp==death.timestamp && *victim_id==pid)
                });
                let (x, y, zone, killer, assists) = match event {
                    Some(SlimEvent::ChampionKill {
                        x,
                        y,
                        killer_id,
                        assisting,
                        ..
                    }) => (
                        Some(x),
                        Some(y),
                        zone_of(*x as f64, *y as f64, snapshot.map_id),
                        champ(*killer_id),
                        assisting
                            .iter()
                            .filter_map(|id| champ(*id))
                            .collect::<Vec<_>>(),
                    ),
                    _ => (None, None, "位置未知".to_owned(), None, vec![]),
                };
                let card_id = brief
                    .deaths
                    .as_ref()
                    .and_then(|list| list.get(index))
                    .and_then(|line| line.card_id.as_ref());
                views.push(json!({
                    "index": index, "cardId": card_id,
                    "ms": death.timestamp, "time": fmt_time(death.timestamp as f64),
                    "zone": zone, "killer": killer.unwrap_or("防御塔/小兵"), "assists": assists,
                    "kind": death.kind, "kindCn": death_plain(death.kind).0,
                    "resp": resp, "blame": death.responsibility,
                    "enemies": death.enemies, "allies": death.allies,
                    "traded": death.traded.unwrap_or(false), "x": x, "y": y
                }));
            }
            Some(views)
        } else {
            None
        };
        let parts: Vec<_> = brief
            .parts
            .iter()
            .map(|part| {
                json!({
                    "key": part.key,
                    "cn": part.cn,
                    "value": part.value,
                    "bar": part.value.clamp(-3.,3.),
                    "level": part.level.as_str(),
                    "stats": part.stats
                })
            })
            .collect();
        players.insert(
            pid,
            json!({
                "participantId": pid,
                "teamId": player.team_id,
                "side": side(player.team_id),
                "name": player.name,
                "champion": player.champion,
                "championId": player.champion_id,
                "isMe": player.is_me,
                "win": player.win,
                "kills": player.kills,
                "deaths": player.deaths,
                "assists": player.assists,
                "position": position_str(player.team_position),
                "roleCn": brief.role,
                "label": score.label,
                "total": score.total,
                "rank": baseline.then_some(&brief.rank),
                "parts": parts,
                "flags": flags,
                "deathList": deaths,
                "deathCounts": deaths.as_ref().map(|_|counts),
                "deathSummary": brief.death_summary,
                "items": items.remove(&pid).unwrap_or_default(),
                "opponentId": opp
            }),
        );
    }
    facts::attach(&mut players);
    let kills = |team| {
        roster
            .iter()
            .filter(|player| player.team_id == team)
            .map(|player| player.kills)
            .sum::<i64>()
    };
    let mut reason = attr.win_reason;
    for card in cards {
        reason = reason.replace(
            &format!("[{}] ", card.id),
            &format!("{} ", card.text.split(' ').next().unwrap_or_default()),
        );
    }
    let header = json!({
        "winner": roster.iter().find(|player|player.win).map(|player|side(player.team_id)),
        "queueName": snapshot.queue_name.as_deref().filter(|name|!name.is_empty()).unwrap_or("对局"),
        "durationText": format!("{} 分钟",snapshot.duration_seconds/60),
        "kills": {"blue": kills(100), "red": kills(200)},
        "keyReason": reason
    });
    Ok(json!({
        "header": header,
        "matchup": matchup(&analysis),
        "players": players,
        "defaultPid": me.participant_id,
        "goldCurve": tl.map(|timeline|curve(timeline,&analysis,cards)),
        "medianFirstLegendaryMs": median,
        "durationMs": snapshot.duration_seconds*1000,
        "mapId": snapshot.map_id,
        "hasTimeline": tl.is_some(),
        "hasLanes": lanes,
        "hasItemBuild": snapshot.mode_context.has_item_build,
        "hasBaseline": baseline
    }))
}

#[tauri::command]
pub async fn get_match_review(game: Value) -> Result<Value, String> {
    let mut fingerprint = DefaultHasher::new();
    game.hash(&mut fingerprint);
    let game: LcuGame = serde_json::from_value(game).map_err(|_| "对局数据无法解析")?;
    let enabled = crate::ai_model::config_switch_on("aiUseTimeline").await;
    enabled.hash(&mut fingerprint);
    let names = AppBackend.champion_names();
    names
        .iter()
        .collect::<BTreeMap<_, _>>()
        .hash(&mut fingerprint);
    let item = entry(fingerprint.finish());
    item.response
        .get_or_try_init(|| async {
            let (timeline, status) = if matches!(game.map_id, 11 | 12) {
                crate::ai_review::io::load_timeline(&game, enabled).await
            } else {
                (None, TimelineStatus::Unavailable)
            };
            let input = from_lcu(
                &game,
                timeline.as_ref(),
                &NameTable::new(names),
                game.queried_puuid(),
            );
            let mut model = build(&input)?;
            if let Some(players) = model["players"].as_object_mut() {
                for player in players.values_mut() {
                    player["reviewId"] = json!(item.id);
                }
            }
            Ok(json!({"model":model,"status":status,"gameId":game.game_id}))
        })
        .await
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ui_fixtures_match_the_command_model() {
        for (name, queue, mode, map, timeline) in [
            ("ranked", 420, "CLASSIC", 11, true),
            ("notl", 420, "CLASSIC", 11, false),
            ("aram", 450, "ARAM", 12, true),
            ("kiwi", 2400, "KIWI", 11, true),
            ("arena", 1700, "CHERRY", 11, false),
        ] {
            let (mut game, slim) = crate::match_analysis::test_support::regression_fixture('b');
            game.queue_id = queue;
            game.game_mode = mode.into();
            game.map_id = map;
            let input = from_lcu(
                &game,
                timeline.then_some(&slim),
                &NameTable::default(),
                game.queried_puuid(),
            );
            let actual = build(&input).unwrap();
            let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../src/components/record/review/__tests__/fixtures")
                .join(format!("{name}.json"));
            let expected: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            let diff = crate::ai_review::parity::first_json_diff(name, &expected, &actual);
            assert_eq!(diff, None);
        }
    }

    #[test]
    fn positions_keep_order_and_handle_missing_rosters() {
        let empty = LcuGame::default();
        let jungle =
            serde_json::from_value(json!({"participants":[{"spell1Id":11,"championId":64}]}))
                .unwrap();
        assert_eq!(
            infer_positions(vec![empty, jungle]),
            vec![TeamPosition::Unknown, TeamPosition::Jungle]
        );
    }

    #[test]
    fn same_input_shares_one_result_and_different_input_cannot_reuse_it() {
        let first = entry(10);
        assert!(Arc::ptr_eq(&first, &entry(10)));
        assert_ne!(first.id, entry(20).id);
    }
    #[test]
    fn review_with_and_without_timeline() {
        let (game, slim) = crate::match_analysis::test_support::regression_fixture('b');
        for timeline in [Some(&slim), None] {
            let input = from_lcu(&game, timeline, &NameTable::default(), game.queried_puuid());
            let model = build(&input).unwrap();
            assert_eq!(model["players"].as_object().unwrap().len(), 10);
            assert_eq!(model["hasTimeline"], timeline.is_some());
            assert_eq!(model["goldCurve"]["points"].is_array(), timeline.is_some());
            for player in model["players"].as_object().unwrap().values() {
                assert!(player["label"].is_string());
                assert!(player["parts"]
                    .as_array()
                    .is_some_and(|parts| !parts.is_empty()));
                assert_eq!(player["deathList"].is_array(), timeline.is_some());
            }
        }
    }
}
