use super::{json, BTreeMap, Value};
use crate::match_analysis::js::js_round;

pub(super) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
pub(super) fn num(value: &Value, key: &str) -> f64 {
    value[key].as_f64().unwrap_or_default()
}
pub(super) fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn facts(me: &Value, team: &[&Value]) -> Vec<Value> {
    let mut out = vec![];
    let mut push = |kind: &str,
                    headline: String,
                    detail: Option<String>,
                    score: f64,
                    good: bool| {
        out.push(json!({"kind":kind,"headline":headline,"detail":detail,"score":score,"polarity":if good{"good"}else{"bad"}}))
    };
    let deaths = list(me, "deathList");
    let traded: Vec<_> = deaths
        .iter()
        .filter(|death| death["traded"] == true)
        .collect();
    if let Some(first) = traded.first() {
        let count = traded.len();
        let headline = if count == 1 {
            format!(
                "被 {} 包 {} 拖住，队友趁机拿到资源",
                first["enemies"], first["allies"]
            )
        } else {
            format!("{count} 次以少打多拖住对面，队友趁机拿到资源")
        };
        push(
            "traded",
            headline,
            Some(format!("{} {}", text(first, "time"), text(first, "zone"))),
            3. + count as f64 * 0.3,
            true,
        );
    }
    let count = deaths.len();
    if count >= 3 {
        let blame =
            js_round(deaths.iter().map(|death| num(death, "blame")).sum::<f64>() * 10.) / 10.;
        let ratio = blame / count as f64;
        let kind = |name: &str| deaths.iter().filter(|death| death["kind"] == name).count();
        if ratio <= 0.5 {
            let mut reasons = [
                ("队友先崩", kind("collapse")),
                (
                    "以少打多",
                    deaths
                        .iter()
                        .filter(|death| num(death, "enemies") - num(death, "allies") >= 2.)
                        .count(),
                ),
                ("被抓", kind("ganked")),
                ("团战中", kind("fight")),
            ];
            reasons.sort_by_key(|reason| std::cmp::Reverse(reason.1));
            let detail = reasons
                .iter()
                .filter(|reason| reason.1 > 0)
                .take(2)
                .map(|(why, times)| format!("{why} {times} 次"))
                .collect::<Vec<_>>()
                .join(" · ");
            push(
                "blame",
                format!("{count} 次阵亡，本人责任只算 {blame} 次"),
                (!detail.is_empty()).then_some(detail),
                1. + (1. - ratio) * 3.,
                true,
            );
        } else if count >= 5 && ratio >= 0.9 {
            let solo = kind("solo") + kind("isolated");
            push(
                "blame",
                format!("{count} 次阵亡，{blame} 次算自己的"),
                (solo > 0).then(|| format!("被单杀 / 落单 {solo} 次")),
                1. + count as f64 / 5.,
                false,
            );
        }
    }
    if team.len() >= 3 {
        let kda = |player: &Value| {
            (num(player, "kills") + num(player, "assists")) / num(player, "deaths").max(1.)
        };
        let kda_rank = 1 + team.iter().filter(|player| kda(player) > kda(me)).count();
        let rank = 1 + team
            .iter()
            .filter(|player| num(player, "total") > num(me, "total"))
            .count();
        let gap = kda_rank.abs_diff(rank);
        if gap >= 2 {
            let good = kda_rank > rank;
            push(
                "contrast",
                format!("KDA 队内第 {kda_rank}，评分队内第 {rank}"),
                Some(
                    if good {
                        "数据不好看，活没少干"
                    } else {
                        "数据好看，作用有限"
                    }
                    .to_string(),
                ),
                1.5 + gap as f64 * 0.5,
                good,
            );
        }
    }
    for part in list(me, "parts") {
        let level = text(part, "level");
        if matches!(level, "大幅领先" | "大幅落后") {
            push(
                "standout",
                format!("{}{level}同位置同英雄", text(part, "cn")),
                part["stats"][0].as_str().map(str::to_owned),
                1.5 + (num(part, "value").abs() - 1.5).min(2.) * 0.5,
                level == "大幅领先",
            );
        }
    }
    for direction in ["前", "后"] {
        if let Some(rank) = text(me, "rank")
            .split_once(&format!("{direction} "))
            .and_then(|(_, tail)| tail.split_once('%'))
            .and_then(|(digits, _)| digits.parse::<u32>().ok())
            .filter(|rank| *rank <= 20)
        {
            push(
                "rank",
                format!("本局表现约在同位置玩家{direction} {rank}%"),
                None,
                1. + (25 - rank) as f64 / 10.,
                direction == "前",
            );
            break;
        }
    }
    out.sort_by(|left, right| num(right, "score").total_cmp(&num(left, "score")));
    out
}

pub(super) fn attach(players: &mut BTreeMap<i64, Value>) {
    let total = |player: &&Value| num(player, "total");
    let best = players
        .values()
        .min_by(|left, right| total(right).total_cmp(&total(left)));
    let worst = players
        .values()
        .filter(|player| player["win"] == false)
        .min_by(|left, right| total(left).total_cmp(&total(right)));
    let picks = json!({"keyPid":best.map(|player|&player["participantId"]),"blamePid":worst.map(|player|&player["participantId"])});
    let results: Vec<_> = players
        .values()
        .map(|player| {
            facts(
                player,
                &players
                    .values()
                    .filter(|other| other["teamId"] == player["teamId"])
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    for (player, result) in players.values_mut().zip(results) {
        player["shareFacts"] = Value::Array(result);
        player["modelPicks"] = picks.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn facts_and_tied_picks() {
        let mut players = BTreeMap::from([
            (
                1,
                json!({"participantId":1,"total":5,"win":true,"rank":"前 10%"}),
            ),
            (
                2,
                json!({"participantId":2,"total":5,"win":false,"deathList":[{"blame":0.5},{"blame":0.5},{"blame":0.5}]}),
            ),
        ]);
        attach(&mut players);
        assert_eq!(players[&1]["modelPicks"], json!({"keyPid":1,"blamePid":2}));
        assert_eq!(players[&1]["shareFacts"][0]["kind"], "rank");
        assert_eq!(
            players[&2]["shareFacts"][0]["headline"],
            "3 次阵亡，本人责任只算 1.5 次"
        );
    }
}
