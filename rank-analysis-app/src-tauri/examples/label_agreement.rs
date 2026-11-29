//! 106 条线上玩家标注的队内一致率评测（P3；对拍 / 复测专用，子项目 3 再决定是否并入 Rust 管线）。
//!
//! 口径同 `scratchpad/ablation/zzAblation2.eval.ts` 的「现行」行：只取 420 / 440；「最关键」（key_pick）在本队没有队友总分严格更高
//! 记命中，「最犯罪」（blame_pick）在本队没有队友严格更低记命中；一致率 = 两类命中之和 / 两类样本之和。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example label_agreement -- <ablation 目录> [--mode sgp-inputs|app] [--expect <agree-ts.json>] [--out <结果.json>]
//!
//! - `sgp-inputs`（默认）：打分输入走 `scoring_inputs_from_summary`（TS `toScoringInputs` 的镜像），与 TS 评测同口径
//! - `app`：走 `from_sgp` + `analyze`（Rust 生产装配：分路解析、地图取 SUMMARY），只作对照
//! - `--expect`：与 TS 导出逐局逐人比总分（|差| ≤ 1e-9）与命中标记
//! - `--out`：写出逐局命中与总分，供修复前后对比
//!
//! ⚠️ 标注与对局数据含个人信息，目录与输出都只能在仓库外。
//!
//! 退出码：0 通过；1 读取 / 解析失败或与 `--expect` 不一致；2 用法错误

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use rank_analysis_lib::lcu::api::timeline::{slim_from_raw, RawDetailsJson};
use rank_analysis_lib::match_analysis::analyze;
use rank_analysis_lib::match_analysis::input::{from_sgp, NameTable, SgpSummary};
use rank_analysis_lib::match_analysis::scoring::baseline::DEFAULT_SCORING_DATA;
use rank_analysis_lib::match_analysis::scoring::score::{
    score_players, scoring_inputs_from_summary, ScoringContext,
};
use serde::Deserialize;
use serde_json::{json, Value};

/// 标注里被选中的玩家（`slot` 即 participantId）
#[derive(Deserialize, Debug, Clone)]
struct Pick {
    slot: i64,
    #[serde(rename = "teamId")]
    team_id: i64,
}

/// `labels.json` 的一条（只声明用到的字段）
#[derive(Deserialize, Debug, Clone)]
struct Label {
    game_id: i64,
    platform: String,
    key_pick: Option<Pick>,
    blame_pick: Option<Pick>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    SgpInputs,
    App,
}

/// 一名玩家的评测结果：participantId、队伍、总分、标签
#[derive(Debug, Clone, PartialEq)]
struct Row {
    participant_id: i64,
    team_id: i64,
    total: f64,
    label: String,
}

/// 一局的评测结果
#[derive(Debug, Clone, PartialEq)]
struct GameResult {
    id: String,
    key: Option<bool>,
    blame: Option<bool>,
    rows: Vec<Row>,
}

fn read_gz_json(path: &Path) -> Result<Value, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = String::new();
    GzDecoder::new(file)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// 去掉对象与其 `participants[*]` 里值为 null 的键：TS 用 `??` 读字段，显式 null 与缺失同义；
/// Rust 非 `Option` 字段遇 null 会整行拒收（规格「SGP 宽容度」待办），去掉后走 `#[serde(default)]`
fn strip_nulls(v: &mut Value) {
    if let Value::Object(map) = v {
        map.retain(|_, x| !x.is_null());
        if let Some(Value::Array(ps)) = map.get_mut("participants") {
            for p in ps {
                if let Value::Object(pm) = p {
                    pm.retain(|_, x| !x.is_null());
                }
            }
        }
    }
}

/// 队内名次（TS `teamRank`）：1 + 同队里总分严格更高（`low` 时严格更低）的人数；被选者无分数时按 NaN 比较（恒为第 1，同 TS）
fn team_rank(rows: &[Row], pick: &Pick, low: bool) -> usize {
    let v = rows
        .iter()
        .find(|r| r.participant_id == pick.slot)
        .map_or(f64::NAN, |r| r.total);
    1 + rows
        .iter()
        .filter(|r| r.team_id == pick.team_id && if low { r.total < v } else { r.total > v })
        .count()
}

/// 评一局；非 420 / 440 返回 `None`
fn evaluate(dir: &Path, label: &Label, mode: Mode) -> Result<Option<GameResult>, String> {
    let id = format!("{}_{}", label.platform, label.game_id);
    let games = dir.join("games");
    let mut summary_raw = read_gz_json(&games.join(format!("{id}.SUMMARY.json.gz")))?;
    let mut summary_json = summary_raw["json"].take();
    strip_nulls(&mut summary_json);
    let summary: SgpSummary =
        serde_json::from_value(summary_json).map_err(|e| format!("{id} SUMMARY: {e}"))?;
    if ![420, 440].contains(&summary.queue_id) {
        return Ok(None);
    }
    let mut details_raw = read_gz_json(&games.join(format!("{id}.DETAILS.json.gz")))?;
    let details: RawDetailsJson = serde_json::from_value(details_raw["json"].take())
        .map_err(|e| format!("{id} DETAILS: {e}"))?;
    let slim = slim_from_raw(details, &HashMap::new());
    let rows: Vec<Row> = match mode {
        Mode::SgpInputs => {
            let s = scoring_inputs_from_summary(&summary, Some(&slim));
            let ctx = ScoringContext {
                queue_id: summary.queue_id,
                has_lanes: true,
            };
            let scores = score_players(&s.inputs, ctx, &DEFAULT_SCORING_DATA);
            s.inputs
                .iter()
                .zip(&scores)
                .map(|(p, sc)| Row {
                    participant_id: p.participant_id,
                    team_id: p.team_id,
                    total: sc.total,
                    label: sc.label.as_str().to_string(),
                })
                .collect()
        }
        Mode::App => {
            let a = analyze(&from_sgp(&summary, Some(&slim), &NameTable::default()));
            a.snapshot
                .players
                .iter()
                .zip(&a.scores)
                .map(|(p, sc)| Row {
                    participant_id: p.participant_id,
                    team_id: p.team_id,
                    total: sc.total,
                    label: sc.label.as_str().to_string(),
                })
                .collect()
        }
    };
    let key = label
        .key_pick
        .as_ref()
        .map(|p| team_rank(&rows, p, false) == 1);
    let blame = label
        .blame_pick
        .as_ref()
        .map(|p| team_rank(&rows, p, true) == 1);
    Ok(Some(GameResult {
        id,
        key,
        blame,
        rows,
    }))
}

/// 千分比（四舍五入）写成 `51.1%`
fn pct(hit: usize, n: usize) -> String {
    if n == 0 {
        return "—".to_string();
    }
    let permille = (hit * 1000 + n / 2) / n;
    format!("{}.{}%", permille / 10, permille % 10)
}

/// 与 TS 导出逐局逐人比；返回不一致描述（为空即一致）
fn compare_with_ts(results: &[GameResult], ts: &Value) -> Vec<String> {
    let mut bad = Vec::new();
    let empty = Vec::new();
    let ts_games = ts["games"].as_array().unwrap_or(&empty);
    if ts_games.len() != results.len() {
        bad.push(format!(
            "局数：TS {} / Rust {}",
            ts_games.len(),
            results.len()
        ));
        return bad;
    }
    for (g, t) in results.iter().zip(ts_games) {
        if t["id"] != g.id.as_str() {
            bad.push(format!("局序不同：TS {} / Rust {}", t["id"], g.id));
            continue;
        }
        if t["key"].as_bool() != g.key || t["blame"].as_bool() != g.blame {
            bad.push(format!(
                "{} 命中：TS key={} blame={} / Rust key={:?} blame={:?}",
                g.id, t["key"], t["blame"], g.key, g.blame
            ));
        }
        let rows = t["totals"].as_array().unwrap_or(&empty);
        if rows.len() != g.rows.len() {
            bad.push(format!(
                "{} 人数：TS {} / Rust {}",
                g.id,
                rows.len(),
                g.rows.len()
            ));
            continue;
        }
        for (r, tr) in g.rows.iter().zip(rows) {
            let ts_total = tr["total"].as_f64().unwrap_or(f64::NAN);
            if tr["participantId"].as_i64() != Some(r.participant_id)
                || (ts_total - r.total).abs() > 1e-9
            {
                bad.push(format!(
                    "{} pid {}：TS 总分 {ts_total} / Rust {}",
                    g.id, r.participant_id, r.total
                ));
            }
        }
    }
    bad
}

fn usage() -> i32 {
    eprintln!("用法：label_agreement <ablation 目录> [--mode sgp-inputs|app] [--expect <agree-ts.json>] [--out <结果.json>]");
    2
}

fn main() {
    std::process::exit(run(std::env::args().skip(1).collect()));
}

fn run(args: Vec<String>) -> i32 {
    let mut dir: Option<PathBuf> = None;
    let mut mode = Mode::SgpInputs;
    let (mut expect, mut out): (Option<PathBuf>, Option<PathBuf>) = (None, None);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--mode" => match it.next().as_deref() {
                Some("sgp-inputs") => mode = Mode::SgpInputs,
                Some("app") => mode = Mode::App,
                _ => return usage(),
            },
            "--expect" => expect = it.next().map(PathBuf::from),
            "--out" => out = it.next().map(PathBuf::from),
            _ if dir.is_none() => dir = Some(PathBuf::from(a)),
            _ => return usage(),
        }
    }
    let Some(dir) = dir else {
        return usage();
    };
    let labels: Vec<Label> = match std::fs::read_to_string(dir.join("labels.json"))
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(l) => l,
        Err(e) => {
            eprintln!("读 labels.json 失败: {e}");
            return 1;
        }
    };

    let (mut results, mut skipped, mut errors) = (Vec::new(), 0usize, 0usize);
    for label in &labels {
        match evaluate(&dir, label, mode) {
            Ok(Some(r)) => results.push(r),
            Ok(None) => skipped += 1,
            Err(e) => {
                errors += 1;
                eprintln!("[错误] {e}");
            }
        }
    }
    let count = |f: fn(&GameResult) -> Option<bool>| -> (usize, usize) {
        let vals: Vec<bool> = results.iter().filter_map(f).collect();
        (vals.iter().filter(|h| **h).count(), vals.len())
    };
    let (key_hit, key_n) = count(|g| g.key);
    let (blame_hit, blame_n) = count(|g| g.blame);
    let (hit, n) = (key_hit + blame_hit, key_n + blame_n);
    println!(
        "[{}] 关键 {key_hit}/{key_n}（{}）  犯罪 {blame_hit}/{blame_n}（{}）  合计 {hit}/{n} = {}  跳过非 420/440 {skipped}  失败 {errors}",
        if mode == Mode::App { "app" } else { "sgp-inputs" },
        pct(key_hit, key_n),
        pct(blame_hit, blame_n),
        pct(hit, n)
    );

    if let Some(path) = out {
        let games: Vec<Value> = results
            .iter()
            .map(|g| {
                json!({
                    "id": g.id,
                    "key": g.key,
                    "blame": g.blame,
                    "totals": g.rows.iter().map(|r| json!({
                        "participantId": r.participant_id, "total": r.total, "label": r.label
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let body = json!({
            "mode": if mode == Mode::App { "app" } else { "sgp-inputs" },
            "keyHit": key_hit, "keyN": key_n, "blameHit": blame_hit, "blameN": blame_n,
            "skippedQueue": skipped, "games": games,
        });
        if let Err(e) = std::fs::write(&path, body.to_string()) {
            eprintln!("写 {} 失败: {e}", path.display());
            return 1;
        }
    }

    if errors > 0 {
        return 1;
    }
    if let Some(path) = expect {
        let ts: Value = match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
        {
            Ok(v) => v,
            Err(e) => {
                eprintln!("读 {} 失败: {e}", path.display());
                return 1;
            }
        };
        let bad = compare_with_ts(&results, &ts);
        if !bad.is_empty() {
            eprintln!("[不一致] {} 处，前 10 处：", bad.len());
            for b in bad.iter().take(10) {
                eprintln!("  {b}");
            }
            return 1;
        }
        println!("与 TS 导出逐局逐人一致（{} 局）", results.len());
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(participant_id: i64, team_id: i64, total: f64) -> Row {
        Row {
            participant_id,
            team_id,
            total,
            label: String::new(),
        }
    }

    #[test]
    fn should_rank_within_team_with_ties_counting_as_first() {
        let rows = vec![
            row(1, 100, 0.5),
            row(2, 100, 0.5),
            row(3, 100, -1.0),
            row(6, 200, 9.0),
        ];
        let pick = |slot| Pick { slot, team_id: 100 };
        assert_eq!(team_rank(&rows, &pick(1), false), 1);
        assert_eq!(team_rank(&rows, &pick(2), false), 1);
        assert_eq!(team_rank(&rows, &pick(3), false), 3);
        assert_eq!(team_rank(&rows, &pick(3), true), 1);
        // 被选者不在名单：TS `undefined` 比较恒假 → 第 1
        assert_eq!(team_rank(&rows, &pick(9), true), 1);
    }

    #[test]
    fn should_strip_nulls_at_top_and_participant_level_only() {
        let mut v = json!({ "a": null, "b": 1, "participants": [{ "x": null, "y": 2, "z": { "k": null } }] });
        strip_nulls(&mut v);
        assert_eq!(
            v,
            json!({ "b": 1, "participants": [{ "y": 2, "z": { "k": null } }] })
        );
    }
}
