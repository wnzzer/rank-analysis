//! 回归诊断（替代 TS `scripts/baseline/diagnose.eval.ts`）：对标注局 A / B 与两局排位 eval 夹具，输出每位玩家的
//! 位置、胜负、KDA、总分 / 分档、分项、标签、减责证据与死亡归责计数，生成 Markdown 校准报告。走 Rust 生产入口 `analyze`。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example baseline_diagnose -- [--eval-dir <dir>] [--report <path>]
//!
//! - 默认 `--eval-dir ../scripts/ai-eval/fixtures`（不入库，可能不存在：缺目录 / 缺文件时在报告里注明跳过）
//! - 报告默认写 `<repo>/.superpowers/sdd/calibration-report.md`（不入库）并打印；eval 局只写「eval #1 / #2」，不写 gameId
//!
//! 退出码：0 报告已写；1 回归夹具读取失败或写报告失败；2 用法错误

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rank_analysis_lib::lcu::api::timeline::SlimTimeline;
use rank_analysis_lib::match_analysis::baseline_build::write_atomic;
use rank_analysis_lib::match_analysis::input::LcuGame;
use rank_analysis_lib::match_analysis::js::{js_round, js_sort_order, js_to_fixed};
use rank_analysis_lib::match_analysis::scoring::death_attribution::DeathKind;
use rank_analysis_lib::match_analysis::scoring::score::PlayerScore;
use rank_analysis_lib::match_analysis::scoring::sub_scores::SUB_SCORE_KEYS;
use rank_analysis_lib::match_analysis::{analyze, from_lcu, NameTable};
use serde_json::Value;

const USAGE: &str = "用法：baseline_diagnose [--eval-dir <dir>] [--report <path>]";
const REGRESSION_DIR: &str = "../src/services/ai/shared/scoring/__tests__/fixtures";
const DEFAULT_EVAL_DIR: &str = "../scripts/ai-eval/fixtures";
const DEFAULT_REPORT: &str = "../../.superpowers/sdd/calibration-report.md";
/// eval 夹具里额外诊断的两局排位（一负一胜，同 TS `EXTRA_GAMES`）；只用来找文件，不进报告
const EXTRA_GAMES: [i64; 2] = [301_056_739_895, 301_050_270_709];
const KINDS: [DeathKind; 6] = [
    DeathKind::Solo,
    DeathKind::Isolated,
    DeathKind::Ganked,
    DeathKind::Fight,
    DeathKind::Collapse,
    DeathKind::Other,
];

struct Case {
    name: String,
    game: LcuGame,
    slim: SlimTimeline,
}

fn read_value(path: &Path) -> Result<Value, String> {
    std::fs::read_to_string(path)
        .map_err(|e| format!("读 {} 失败: {e}", path.display()))
        .and_then(|t| {
            serde_json::from_str(&t).map_err(|e| format!("解析 {} 失败: {e}", path.display()))
        })
}

fn load_regression(which: char) -> Result<Case, String> {
    let mut v = read_value(&Path::new(REGRESSION_DIR).join(format!("regression-{which}.json")))?;
    Ok(Case {
        name: format!("标注局 {}", which.to_ascii_uppercase()),
        game: serde_json::from_value(v["game"].take())
            .map_err(|e| format!("回归局 {which} game: {e}"))?,
        slim: serde_json::from_value(v["slim"].take())
            .map_err(|e| format!("回归局 {which} slim: {e}"))?,
    })
}

/// eval 夹具：`games/<id>.json`（`{ game }`）+ `slim/<id>.json`；缺文件时返回 `Ok(None)`
fn load_eval(dir: &Path, idx: usize, id: i64) -> Result<Option<Case>, String> {
    let (g, s) = (
        dir.join(format!("games/{id}.json")),
        dir.join(format!("slim/{id}.json")),
    );
    if !g.exists() || !s.exists() {
        return Ok(None);
    }
    let mut gv = read_value(&g)?;
    Ok(Some(Case {
        name: format!("eval #{idx}"),
        game: serde_json::from_value(gv["game"].take())
            .map_err(|e| format!("eval #{idx} game: {e}"))?,
        slim: serde_json::from_value(read_value(&s)?)
            .map_err(|e| format!("eval #{idx} slim: {e}"))?,
    }))
}

/// `champions.json`（`[{ value, label }]`）→ 名称表；不存在时为空（显示 `英雄<id>`）
fn names(eval_dir: &Path) -> NameTable {
    let map: HashMap<i64, String> = read_value(&eval_dir.join("champions.json"))
        .ok()
        .and_then(|v| v.as_array().cloned())
        .map(|a| {
            a.iter()
                .filter_map(|c| Some((c["value"].as_i64()?, c["label"].as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    NameTable::new(map)
}

fn f2(v: Option<f64>) -> String {
    v.map_or_else(|| "—".to_string(), |x| js_to_fixed(x, 2))
}

fn as_text<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// 贡献最大（`dir = 1`）或最小（`dir = −1`）的 3 个分项（TS `drivers`，稳定排序）
fn drivers(s: &PlayerScore, dir: f64) -> String {
    let mut v: Vec<(&str, f64)> = SUB_SCORE_KEYS
        .iter()
        .filter_map(|k| s.contributions.get(*k).map(|x| (k.as_str(), x)))
        .collect();
    v.sort_by(|x, y| js_sort_order(dir * (y.1 - x.1)));
    v.iter()
        .take(3)
        .map(|(k, x)| {
            format!(
                "{k} {}{}",
                if *x >= 0.0 { "+" } else { "" },
                js_to_fixed(*x, 2)
            )
        })
        .collect::<Vec<_>>()
        .join("、")
}

fn render_case(c: &Case, names: &NameTable, out: &mut Vec<String>) {
    let a = analyze(&from_lcu(
        &c.game,
        Some(&c.slim),
        names,
        c.game.queried_puuid(),
    ));
    let snap = &a.snapshot;
    out.push(format!(
        "## {}（队列 {}，{} 分钟）",
        c.name,
        snap.queue_id,
        js_round(snap.duration_seconds as f64 / 60.0)
    ));
    out.push(String::new());
    out.push("| pid | 英雄 | 位置 | 胜负 | KDA | 总分 | 分位段 | 对线 | 团战 | 死亡质量 | 发育 | 资源 | 视野 | 标签 | 减责证据 | 死亡归责 |".to_string());
    out.push("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|".to_string());
    for s in &a.scores {
        let Some(p) = snap
            .players
            .iter()
            .find(|x| x.participant_id == s.participant_id)
        else {
            continue;
        };
        let counts: Vec<String> = KINDS
            .iter()
            .map(|k| {
                (
                    *k,
                    s.deaths
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .filter(|d| d.kind == *k)
                        .count(),
                )
            })
            .filter(|(_, n)| *n > 0)
            .map(|(k, n)| format!("{}×{n}", as_text(k)))
            .collect();
        let mit = if s.mitigation.mitigated {
            format!("是：{}", s.mitigation.reasons.join("；"))
        } else {
            "否".to_string()
        };
        out.push(format!(
            "| {} | {} | {} | {} | {}/{}/{} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {mit} | {} |",
            s.participant_id,
            p.champion,
            as_text(p.team_position),
            if p.win { "胜" } else { "负" },
            p.kills,
            p.deaths,
            p.assists,
            f2(Some(s.total)),
            s.band,
            f2(s.sub.lane),
            f2(s.sub.teamfight),
            f2(s.sub.death_quality),
            f2(s.sub.growth),
            f2(s.sub.resources),
            f2(s.sub.vision),
            s.label.as_str(),
            if counts.is_empty() { "—".to_string() } else { counts.join(" ") }
        ));
    }
    let mut ranked: Vec<&PlayerScore> = a.scores.iter().collect();
    ranked.sort_by(|x, y| js_sort_order(y.total - x.total));
    let name_of = |id: i64| {
        snap.players
            .iter()
            .find(|x| x.participant_id == id)
            .map_or_else(String::new, |p| {
                format!(
                    "{}(pid {id}, {}, {})",
                    p.champion,
                    as_text(p.team_position),
                    if p.win { "胜" } else { "负" }
                )
            })
    };
    if let (Some(hi), Some(lo)) = (ranked.first(), ranked.last()) {
        out.push(String::new());
        out.push(format!(
            "- 最高分 {} 总分 {}，主要贡献：{}。",
            name_of(hi.participant_id),
            f2(Some(hi.total)),
            drivers(hi, 1.0)
        ));
        out.push(format!(
            "- 最低分 {} 总分 {}，主要拖累：{}。",
            name_of(lo.participant_id),
            f2(Some(lo.total)),
            drivers(lo, -1.0)
        ));
        out.push(String::new());
    }
}

fn main() {
    std::process::exit(run(&std::env::args().skip(1).collect::<Vec<_>>()));
}

fn run(args: &[String]) -> i32 {
    let (mut eval_dir, mut report) = (
        PathBuf::from(DEFAULT_EVAL_DIR),
        PathBuf::from(DEFAULT_REPORT),
    );
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let target = match flag.as_str() {
            "--eval-dir" => &mut eval_dir,
            "--report" => &mut report,
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        };
        match it.next() {
            Some(v) => *target = PathBuf::from(v),
            None => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
    }
    let names = names(&eval_dir);
    let mut out = vec!["# 评分校准报告（自动生成）".to_string(), String::new()];
    let mut cases = Vec::new();
    for which in ['a', 'b'] {
        match load_regression(which) {
            Ok(c) => cases.push(c),
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
    }
    if eval_dir.is_dir() {
        for (i, id) in EXTRA_GAMES.iter().enumerate() {
            match load_eval(&eval_dir, i + 1, *id) {
                Ok(Some(c)) => cases.push(c),
                Ok(None) => out.push(format!("> 跳过 eval #{}：夹具缺失", i + 1)),
                Err(_) => out.push(format!("> 跳过 eval #{}：读取或解析失败", i + 1)),
            }
        }
    } else {
        out.push(format!(
            "> eval 夹具目录不存在（{}），跳过 2 局 eval",
            eval_dir.display()
        ));
    }
    out.push(String::new());
    for c in &cases {
        render_case(c, &names, &mut out);
    }
    let text = out.join("\n");
    println!("{text}");
    if let Err(e) = write_atomic(&report, &text) {
        eprintln!("写 {} 失败: {e}", report.display());
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 本机没有 eval 夹具：照常出两局回归报告，注明跳过，退出码 0
    #[test]
    fn should_report_regression_games_and_note_missing_eval_fixtures() {
        let dir = std::env::temp_dir().join(format!("bb-diagnose-{}", std::process::id()));
        let report = dir.join("r.md");
        let code = run(&[
            "--eval-dir".to_string(),
            dir.join("no-such").to_string_lossy().into_owned(),
            "--report".to_string(),
            report.to_string_lossy().into_owned(),
        ]);
        let text = std::fs::read_to_string(&report).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 0);
        assert!(text.contains("## 标注局 A（队列 "), "{text}");
        assert!(text.contains("## 标注局 B（队列 "), "{text}");
        assert!(text.contains("跳过 2 局 eval"), "{text}");
        assert_eq!(text.matches("- 最高分 ").count(), 2);
    }

    /// eval 文件存在但无法解析：报告只写通用原因，不回显路径（路径里有 gameId）
    #[test]
    fn should_not_echo_game_id_when_eval_fixture_is_invalid() {
        let dir = std::env::temp_dir().join(format!("bb-diagnose-bad-{}", std::process::id()));
        let id = EXTRA_GAMES[0];
        std::fs::create_dir_all(dir.join("games")).unwrap();
        std::fs::create_dir_all(dir.join("slim")).unwrap();
        std::fs::write(dir.join(format!("games/{id}.json")), "not json").unwrap();
        std::fs::write(dir.join(format!("slim/{id}.json")), "{}").unwrap();
        let report = dir.join("r.md");
        let code = run(&[
            "--eval-dir".to_string(),
            dir.to_string_lossy().into_owned(),
            "--report".to_string(),
            report.to_string_lossy().into_owned(),
        ]);
        let text = std::fs::read_to_string(&report).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 0);
        assert!(text.contains("跳过 eval #1：读取或解析失败"), "{text}");
        assert!(!text.contains(&id.to_string()), "{text}");
        assert!(!text.contains("301056"), "{text}");
    }
}
