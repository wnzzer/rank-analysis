use super::{
    copy::*,
    facts::{list, num, text},
    CACHE,
};
use crate::ai_model::{resolve_chat_target, resolve_scene_model, JSON_RESPONSE_FORMAT};
use crate::command::ai::{register_stream, stream_chat, ChatOptions};
use crate::match_analysis::timeline::extract_numbers;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dispute {
    kind: String,
    mine_pid: i64,
}

fn stats(part: &Value) -> String {
    list(part, "stats")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("，")
}
fn kda(player: &Value) -> String {
    format!(
        "KDA {}/{}/{}",
        player["kills"], player["deaths"], player["assists"]
    )
}
fn result(player: &Value) -> &'static str {
    if player["win"] == true {
        "胜方"
    } else {
        "败方"
    }
}

fn card(player: &Value, tags: &[&str], praise: bool) -> String {
    let own = player["isMe"] == true;
    let mut identity = vec![text(player, "roleCn"), result(player)];
    if own {
        identity.push("就是玩家本人，称呼为「你」")
    }
    identity.extend_from_slice(tags);
    let mut lines = vec![format!(
        "{}（{}）",
        text(player, "champion"),
        identity.join("，")
    )];
    if !own {
        lines.push(kda(player))
    }
    let parts = list(player, "parts")
        .iter()
        .filter(|part| !(praise || own) || matches!(text(part, "level"), "领先" | "大幅领先"))
        .map(|part| {
            let values = stats(part);
            let suffix = if values.is_empty() {
                String::new()
            } else {
                format!("（{values}）")
            };
            format!("{}{}{suffix}", text(part, "cn"), text(part, "level"))
        })
        .collect::<Vec<_>>();
    if !parts.is_empty() {
        lines.push(format!(
            "{}：{}",
            if own {
                "做得好的"
            } else if praise {
                "打得好的"
            } else {
                "分项（相对同位置同英雄）"
            },
            parts.join("、")
        ))
    }
    if praise && !own {
        return lines.join("\n");
    }
    let deaths = list(player, "deathList");
    let shown = deaths
        .iter()
        .filter_map(|death| {
            let mut bits = vec![];
            if !own || num(death, "enemies") > num(death, "allies") {
                bits.push(format!(
                    "我方 {} 人、对面 {} 人",
                    death["allies"], death["enemies"]
                ))
            }
            if death["traded"] == true {
                bits.push("队友趁机换到了资源".into())
            }
            if own && bits.is_empty() && !matches!(text(death, "kind"), "ganked" | "collapse") {
                return None;
            }
            let suffix = if bits.is_empty() {
                String::new()
            } else {
                format!("（{}）", bits.join("，"))
            };
            Some(format!(
                "{} {}{suffix}",
                text(death, "time"),
                text(death, "kindCn")
            ))
        })
        .take(8)
        .collect::<Vec<_>>();
    if !shown.is_empty() {
        let more = if !own && deaths.len() > 8 {
            format!("，其余 {} 次略", deaths.len() - 8)
        } else {
            String::new()
        };
        lines.push(format!(
            "{}：{}{more}",
            if own {
                "不该算在他头上的阵亡"
            } else {
                "阵亡明细"
            },
            shown.join("；")
        ));
    } else if !own && !text(player, "deathSummary").is_empty() {
        lines.push(format!("阵亡：{}", text(player, "deathSummary")))
    }
    if !own {
        let facts = list(player, "shareFacts")
            .iter()
            .map(|fact| {
                let title = text(fact, "headline");
                match fact["detail"].as_str() {
                    Some(detail) => format!("{title}（{detail}）"),
                    None => title.to_string(),
                }
            })
            .collect::<Vec<_>>();
        if !facts.is_empty() {
            lines.push(format!("值得一提：{}", facts.join("；")))
        }
    }
    lines.join("\n")
}

fn comparisons(target: &Value, players: &[&Value]) -> Vec<String> {
    let mut rows = vec![];
    for (label, unit, key, keyword, index) in [
        ("击杀参与率", "%", "teamfight", "参团率", 0),
        ("团战缺席场次", " 场", "teamfight", "团战缺席", 1),
        ("大型野怪资源在场率", "%", "resources", "资源在场率", 0),
        ("每分钟经济", "", "growth", "每分钟经济", 0),
        ("阵亡次数", " 次", "deaths", "", 0),
        ("自身问题的阵亡", " 次", "deathQuality", "自身问题", 0),
        ("落单被杀", " 次", "isolated", "", 0),
    ] {
        let metric = |player: &Value| match key {
            "deaths" => player["deaths"].as_f64(),
            "isolated" => player["deathList"].as_array().map(|deaths| {
                deaths
                    .iter()
                    .filter(|death| death["kind"] == "isolated")
                    .count() as f64
            }),
            _ => {
                let part = list(player, "parts")
                    .iter()
                    .find(|part| part["key"] == key)?;
                let stat = list(part, "stats")
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|stat| stat.contains(keyword))?;
                stat.split(|ch: char| !ch.is_ascii_digit() && ch != '.')
                    .filter(|token| !token.is_empty())
                    .nth(index)?
                    .parse::<f64>()
                    .ok()
            }
        };
        let Some(mine) = metric(target) else { continue };
        let others: Vec<_> = players
            .iter()
            .filter(|player| {
                player["teamId"] == target["teamId"]
                    && player["isMe"] != true
                    && player["participantId"] != target["participantId"]
            })
            .filter_map(|player| metric(player))
            .collect();
        if others.len() < 2 {
            continue;
        }
        let higher = others.iter().filter(|value| **value > mine).count();
        let lower = others.iter().filter(|value| **value < mine).count();
        let rank = match (higher, lower) {
            (0, 0) => "几个人一样".into(),
            (0, _) => "几个人里最高".into(),
            (_, 0) => "几个人里最低".into(),
            _ => format!("第 {} 高", higher + 1),
        };
        let low = others.iter().copied().fold(f64::INFINITY, f64::min);
        let high = others.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let range = if low == high {
            format!("{low}{unit}")
        } else {
            format!("{low}～{high}{unit}")
        };
        rows.push(format!(
            "- {label}：{} {mine}{unit}（{rank}）｜其余队友 {range}",
            text(target, "champion")
        ));
    }
    rows
}

fn prompt(model: &Value, disputes: &[Dispute], note: &str) -> Option<String> {
    if !(1..=2).contains(&disputes.len())
        || (disputes.len() == 2 && disputes[0].kind == disputes[1].kind)
        || !(4..=crate::command::match_label::MAX_NOTE_CHARS).contains(&note.trim().chars().count())
    {
        return None;
    }
    let mut players: Vec<_> = model["players"].as_object()?.values().collect();
    players.sort_by_key(|player| player["participantId"].as_i64());
    let me = players
        .iter()
        .copied()
        .find(|player| player["isMe"] == true);
    let who = |player: &Value| {
        if player["isMe"] == true {
            return "玩家自己".to_string();
        }
        let side = match me {
            None => result(player),
            Some(own) if own["teamId"] == player["teamId"] => "你的队友",
            _ => "对面的",
        };
        format!(
            "{side}{}{}",
            text(player, "roleCn"),
            text(player, "champion")
        )
    };
    let mut lines = vec!["【分歧】".to_owned()];
    let mut involved: Vec<(&Value, Vec<&str>, bool)> = vec![];
    let mut compare = vec![];
    for dispute in disputes {
        let (key, label, field) = match dispute.kind.as_str() {
            "key" => (true, "最关键", "keyPid"),
            "blame" => (false, "最犯罪", "blamePid"),
            _ => return None,
        };
        let mine = *players
            .iter()
            .find(|player| player["participantId"] == dispute.mine_pid)?;
        let selected = *players
            .iter()
            .find(|player| player["participantId"] == mine["modelPicks"][field])?;
        if mine == selected {
            return None;
        }
        lines.push(format!(
            "- {label}：玩家认为是{}，评分选的是{}",
            who(mine),
            who(selected)
        ));
        for (player, tag) in [
            (
                mine,
                if key {
                    "玩家认为他是全场打得最好的"
                } else {
                    "玩家认为他最犯罪"
                },
            ),
            (
                selected,
                if key {
                    "评分选的最关键"
                } else {
                    "评分选的最犯罪"
                },
            ),
        ] {
            if !key && player == selected && player["isMe"] != true {
                continue;
            }
            if let Some(row) = involved
                .iter_mut()
                .find(|row| row.0["participantId"] == player["participantId"])
            {
                row.1.push(tag);
                row.2 &= key;
            } else {
                involved.push((player, vec![tag], key))
            }
        }
        if !key && mine["isMe"] != true {
            let rows = comparisons(mine, &players);
            if !rows.is_empty() {
                compare.push(format!(
                    "【队内对比 · {}和同队其他人（不含玩家本人）】",
                    text(mine, "champion")
                ));
                compare.extend(rows);
                compare.push(String::new())
            }
        }
    }
    lines.push(String::new());
    if let Some(own) = me {
        let included = |player: &Value| {
            involved
                .iter()
                .any(|row| row.0["participantId"] == player["participantId"])
        };
        lines.push(format!("【事实 · 玩家这边（{}）】", result(own)));
        if !included(own) {
            lines.extend([card(own, &[], false), String::new()])
        }
        for (player, tags, praise) in &involved {
            if player["teamId"] == own["teamId"] {
                lines.extend([card(player, tags, *praise), String::new()])
            }
        }
        let rest: Vec<_> = players
            .iter()
            .filter(|player| {
                player["teamId"] == own["teamId"] && player["isMe"] != true && !included(player)
            })
            .collect();
        if !rest.is_empty() {
            lines.push("玩家的其余队友：".into());
            for player in rest {
                let mut bits = vec![kda(player)];
                for key in ["teamfight", "resources"] {
                    if let Some(part) = list(player, "parts").iter().find(|part| part["key"] == key)
                    {
                        let values = stats(part);
                        if !values.is_empty() {
                            bits.push(values)
                        }
                    }
                }
                lines.push(format!(
                    "- {} {}：{}",
                    text(player, "roleCn"),
                    text(player, "champion"),
                    bits.join("，")
                ));
            }
            lines.push(String::new())
        }
        let mut heading = true;
        for (player, tags, praise) in &involved {
            if player["teamId"] != own["teamId"] {
                if heading {
                    lines.push(format!("【事实 · 对面（{}）】", result(player)));
                    heading = false
                }
                lines.extend([card(player, tags, *praise), String::new()])
            }
        }
    } else {
        lines.push("【事实】".into());
        for (player, tags, praise) in involved {
            lines.extend([card(player, &tags, praise), String::new()])
        }
    }
    lines.extend(compare);
    lines.extend([METRICS.into(), String::new(), NOTES.into()]);
    if !players.iter().any(|player| player["deathList"].is_array()) {
        lines.push(format!("- {MISSING}"))
    }
    Some(format!(
        "{}\n\n【玩家的理由】\n{}",
        lines.join("\n").replace("参团率", "击杀参与率"),
        note.trim()
    ))
}

fn parse(raw: &str, prompt: &str) -> Option<Value> {
    let value = crate::ai_search::schema::extract_json(raw)?;
    let stance = text(&value, "stance");
    let category = text(&value, "category");
    let reply = text(&value, "reply").trim();
    if !matches!(stance, "concede" | "partial" | "hold")
        || !matches!(
            category,
            "absence" | "targeted" | "empty_stats" | "attitude" | "draft" | "teamwork" | "other"
        )
        || !(1..=200).contains(&reply.chars().count())
    {
        return None;
    }
    let allowed = extract_numbers(prompt);
    if !extract_numbers(reply).iter().all(|number| {
        allowed.iter().any(|source| {
            (source - number).abs() <= 0.05 || source.floor() == *number || source.ceil() == *number
        })
    }) {
        return None;
    }
    Some(json!({"stance":stance,"category":category,"reply":reply}))
}

#[tauri::command]
pub async fn request_label_rebuttal(
    request_id: String,
    review_id: String,
    game_id: i64,
    disputes: Vec<Dispute>,
    note: String,
) -> Result<Value, String> {
    let (cancel, _registration) = register_stream(&request_id);
    let entry = CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .find(|item| item.id == review_id)
        .cloned()
        .ok_or("复盘已过期，请重新打开对局")?;
    let response = entry
        .response
        .get()
        .filter(|data| data["gameId"] == game_id)
        .ok_or("对局不匹配")?;
    let user = prompt(&response["model"], &disputes, &note).ok_or("申诉内容无效")?;
    let model = resolve_scene_model("labelRebuttal", "qwen4-max", true).await;
    let target = resolve_chat_target(Some(&model))
        .await
        .ok_or("请先配置 AI 服务")?;
    let options = ChatOptions {
        response_format: Some(JSON_RESPONSE_FORMAT.to_string()),
        cancel: cancel.clone(),
        ..Default::default()
    };
    ask(&user, &model, &cancel, || async {
        stream_chat(&target, SYSTEM, &user, &options, &mut |_| {})
            .await
            .map_err(|_| "AI 回应失败".to_string())
    })
    .await
}

async fn ask<F: std::future::Future<Output = Result<String, String>>>(
    user: &str,
    model: &str,
    cancel: &crate::command::ai::CancelSignal,
    mut send: impl FnMut() -> F,
) -> Result<Value, String> {
    for _ in 0..2 {
        if cancel.is_cancelled() {
            return Err("已取消".into());
        }
        let raw = tokio::time::timeout(Duration::from_secs(20), send())
            .await
            .map_err(|_| "AI 回应超时")??;
        if cancel.is_cancelled() {
            return Err("已取消".into());
        }
        if let Some(mut parsed) = parse(&raw, user) {
            parsed["model"] = json!(model);
            return Ok(parsed);
        }
    }
    Ok(json!({"stance":"unknown","category":"other","reply":FALLBACK,"model":model}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn retry_invalid_json_once_but_never_retry_transport_errors() {
        let cancel = crate::command::ai::CancelSignal::never();
        let valid = json!({"stance":"hold","category":"other","reply":"有道理"}).to_string();
        let mut replies = ["oops".to_owned(), valid].into_iter();
        let parsed = ask("", "test", &cancel, || {
            std::future::ready(Ok(replies.next().unwrap()))
        })
        .await
        .unwrap();
        assert_eq!(parsed["stance"], "hold");
        let mut attempts = 0;
        let fallback = ask("", "test", &cancel, || {
            attempts += 1;
            std::future::ready(Ok("{}".into()))
        })
        .await
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(fallback["reply"], FALLBACK);
        let failed = ask("", "test", &cancel, || {
            attempts += 1;
            std::future::ready(Err("network".into()))
        })
        .await;
        assert!(failed.is_err());
        assert_eq!(attempts, 3);
    }

    #[tokio::test]
    async fn cancellation_discards_late_output_and_prevents_retry() {
        let id = "rebuttal-cancel-test";
        let (cancel, _guard) = register_stream(id);
        let mut attempts = 0;
        let result = ask("", "test", &cancel, || {
            attempts += 1;
            crate::command::ai::cancel_stream(id);
            std::future::ready(Ok(
                json!({"stance":"hold","category":"other","reply":"迟到"}).to_string(),
            ))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(attempts, 1);
    }
    #[test]
    fn prompts_match_typescript_with_and_without_timeline() {
        let (game, slim) = crate::match_analysis::test_support::regression_fixture('b');
        let disputes = [
            Dispute {
                kind: "key".into(),
                mine_pid: 3,
            },
            Dispute {
                kind: "blame".into(),
                mine_pid: 7,
            },
        ];
        for (timeline, expected) in [
            (
                Some(&slim),
                include_str!("../../tests/fixtures/match-review/rebuttal-ranked.txt"),
            ),
            (
                None,
                include_str!("../../tests/fixtures/match-review/rebuttal-notl.txt"),
            ),
        ] {
            let input = crate::match_analysis::from_lcu(
                &game,
                timeline,
                &crate::match_analysis::NameTable::default(),
                game.queried_puuid(),
            );
            let view = super::super::build(&input).unwrap();
            let actual = prompt(&view, &disputes, "对面很强，队友单带不参团").unwrap();
            let normalized = expected.replace("\r\n", "\n");
            for (index, (left, right)) in actual.lines().zip(normalized.lines()).enumerate() {
                assert_eq!(left, right, "line {}", index + 1);
            }
            assert_eq!(actual, normalized.trim_end());
        }
    }
    #[test]
    fn rejects_duplicate_disputes_and_out_of_range_notes() {
        let model = json!({"players":{"1":{"participantId":1,"modelPicks":{"keyPid":2}},"2":{"participantId":2}}});
        let key = || Dispute {
            kind: "key".into(),
            mine_pid: 1,
        };
        assert!(prompt(&model, &[key()], "合理的理由").is_some());
        assert!(prompt(&model, &[key(), key()], "合理的理由").is_none());
        assert!(prompt(&model, &[key()], "  太短  ").is_none());
        assert!(prompt(&model, &[key()], &"字".repeat(201)).is_none());
    }

    #[test]
    fn rejects_unfounded_numbers_and_invalid_output() {
        let valid = json!({"stance":"partial","category":"absence","reply":"击杀参与率不到 38%"});
        assert_eq!(parse(&valid.to_string(), "37.1%"), Some(valid.clone()));
        assert!(parse(&valid.to_string(), "36%").is_none());
        for (field, bad) in [
            ("stance", "unknown"),
            ("category", "x"),
            ("reply", " "),
            ("reply", &"字".repeat(201)),
        ] {
            let mut value = valid.clone();
            value[field] = json!(bad);
            assert!(parse(&value.to_string(), "37.1%").is_none());
        }
    }
    #[test]
    fn protects_self_and_praise_targets() {
        let player = json!({"isMe":true,"champion":"英雄","parts":[{"level":"落后","cn":"发育"}],"deathList":[{"kind":"solo","kindCn":"单杀"}]});
        let own = card(&player, &[], false);
        assert!(!own.contains("落后") && !own.contains("单杀") && !own.contains("KDA"));
        let mut other = player;
        other["isMe"] = json!(false);
        assert!(!card(&other, &[], true).contains("落后"));
        assert!(card(&other, &[], false).contains("落后"));
    }
}
