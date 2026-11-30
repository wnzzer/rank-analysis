//! 整局黄金对拍：逐局比较 Rust 产物与 TS 黄金输出（LCU 黄金 v2 起含时间线卡片 / 队伍上下文 / 选卡，v3 起含阵亡归责 / 指标 / 评分；SGP 评分黄金只比评分层；子项目 2 删除）。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --example parity_check -- <黄金目录>
//!       比对目录下全部 *.golden.json；按归一化字段路径汇总差异。
//!       加 `--allow-old` 才允许目录里有旧版本（< GOLDEN_VERSION）黄金；旧版本黄金只比到 P1，默认视为失败
//!   cargo run --example parity_check -- --sgp-smoke <games.jsonl> [局数，默认 300]
//!       SGP 适配层自洽冒烟（TS 无 SGP 快照路径，无黄金可比）：人数一致、有分路队列的
//!       快照分路等于 SUMMARY 真值
//!
//! 退出码：
//! - 0：全部通过
//! - 1：黄金目录模式下有旧版本黄金（未传 `--allow-old`）、有登记表外差异、单个黄金文件读取 / 解析 / 比对失败、目录项读取失败；
//!   SGP 冒烟模式下有违例、坏行或 0 局
//! - 2：用法错误；读黄金目录失败；目录下没有 *.golden.json；SGP 冒烟读 games.jsonl 失败

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rank_analysis_lib::match_analysis::input::{from_sgp, NameTable, SgpSummary};
use rank_analysis_lib::match_analysis::parity::{
    check_golden, is_sensitive_path, normalize_path, Diff, GOLDEN_VERSION,
};
use rank_analysis_lib::match_analysis::position::TeamPosition;
use rank_analysis_lib::match_analysis::snapshot::build_snapshot;
use serde_json::Value;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let allow_old = args.iter().any(|a| a == "--allow-old");
    let args: Vec<String> = args.into_iter().filter(|a| a != "--allow-old").collect();
    let code = match args.first().map(String::as_str) {
        Some("--sgp-smoke") => match args.get(1) {
            Some(file) => {
                let limit = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(300);
                sgp_smoke(Path::new(file), limit)
            }
            None => usage(),
        },
        Some(dir) => golden_dir(Path::new(dir), allow_old),
        None => usage(),
    };
    std::process::exit(code);
}

fn usage() -> i32 {
    eprintln!("用法：parity_check <黄金目录> [--allow-old] | parity_check --sgp-smoke <games.jsonl> [局数]");
    2
}

/// 某归一化路径上的差异统计
struct PathStat {
    count: usize,
    registered: Option<&'static str>,
    example: String,
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 120 {
        format!("{}…", s.chars().take(120).collect::<String>())
    } else {
        s
    }
}

/// 汇总行的键后缀：按登记号（或登记外）分行，同一路径上登记内与登记外的差异绝不合并
///
/// 行的 `registered` 取首个差异；若不分行，一局登记内的差异会把后续同路径的登记外差异
/// 一并算作登记内，CLI 就会误报通过
fn row_suffix(d: &Diff) -> String {
    match d.registered {
        Some(id) => format!(" [{id}]"),
        None => " 〔登记外〕".to_string(),
    }
}

fn record(by_path: &mut BTreeMap<String, PathStat>, game: &str, d: &Diff) {
    let key = format!("{}{}", normalize_path(&d.path), row_suffix(d));
    let entry = by_path.entry(key).or_insert_with(|| PathStat {
        count: 0,
        registered: d.registered,
        example: if is_sensitive_path(&d.path) {
            format!("{game} {} TS=<redacted> Rust=<redacted>", d.path)
        } else {
            format!(
                "{game} {} TS={} Rust={}",
                d.path,
                short(&d.expected),
                short(&d.actual)
            )
        },
    });
    entry.count += 1;
}

/// 阶段差异：键加「<编号> 阶段」前缀，与 TS 对 R₀ 的差异分开汇总
fn record_stage(by_path: &mut BTreeMap<String, PathStat>, game: &str, stage: &str, d: &Diff) {
    let key = format!(
        "<{stage} 阶段> {}{}",
        normalize_path(&d.path),
        row_suffix(d)
    );
    let entry = by_path.entry(key).or_insert_with(|| PathStat {
        count: 0,
        registered: d.registered,
        example: if is_sensitive_path(&d.path) {
            format!("{game} {} 前=<redacted> 后=<redacted>", d.path)
        } else {
            format!(
                "{game} {} 前={} 后={}",
                d.path,
                short(&d.expected),
                short(&d.actual)
            )
        },
    });
    entry.count += 1;
}

fn golden_dir(dir: &Path, allow_old: bool) -> i32 {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut entry_errors = 0usize;
    match std::fs::read_dir(dir) {
        Ok(rd) => {
            for entry in rd {
                match entry {
                    Ok(e) => {
                        let p = e.path();
                        if p.to_string_lossy().ends_with(".golden.json") {
                            files.push(p);
                        }
                    }
                    Err(e) => {
                        entry_errors += 1;
                        eprintln!("[错误] 读目录项失败 {}: {e}", dir.display());
                    }
                }
            }
        }
        Err(e) => {
            eprintln!("读目录失败 {}: {e}", dir.display());
            return 2;
        }
    }
    files.sort();
    if files.is_empty() {
        eprintln!("{} 下没有 *.golden.json", dir.display());
        return 2;
    }

    let mut by_path: BTreeMap<String, PathStat> = BTreeMap::new();
    // clean：R₀ 与 TS 零差异且各阶段零差异；r0_clean：只看 R₀ 与 TS
    let (mut clean, mut r0_clean, mut errors) = (0usize, 0usize, entry_errors);
    let (mut p2_games, mut p2_cards) = (0usize, 0usize);
    let (mut p3_games, mut p3_players) = (0usize, 0usize);
    let mut old_version = 0usize;
    // (阶段编号, 转换) → 黄金名 → 人数；只含登记内、经谓词重算确认的转换
    let mut transitions: BTreeMap<(&str, String), BTreeMap<String, usize>> = BTreeMap::new();
    for file in &files {
        let report = std::fs::read_to_string(file)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()))
            .and_then(|v| {
                if is_old_golden(&v) {
                    old_version += 1;
                }
                check_golden(&v)
            });
        match report {
            Ok(r) => {
                if r.diffs.is_empty() {
                    r0_clean += 1;
                    if r.stages.iter().all(|s| s.diffs.is_empty()) {
                        clean += 1;
                    }
                }
                if let Some(n) = r.timeline_cards {
                    p2_games += 1;
                    p2_cards += n;
                }
                if let Some(n) = r.scores {
                    p3_games += 1;
                    p3_players += n;
                }
                for d in &r.diffs {
                    record(&mut by_path, &r.name, d);
                }
                for s in &r.stages {
                    for d in &s.diffs {
                        record_stage(&mut by_path, &r.name, s.id, d);
                    }
                    for (tag, n) in &s.tags {
                        *transitions
                            .entry((s.id, tag.clone()))
                            .or_default()
                            .entry(r.name.clone())
                            .or_default() += n;
                    }
                }
            }
            Err(e) => {
                errors += 1;
                eprintln!("[错误] {}: {e}", file.display());
            }
        }
    }

    let unregistered: usize = by_path
        .values()
        .filter(|s| s.registered.is_none())
        .map(|s| s.count)
        .sum();
    let registered: usize = by_path
        .values()
        .filter(|s| s.registered.is_some())
        .map(|s| s.count)
        .sum();
    println!(
        "对拍 {} 局：完全一致（R₀ 与各阶段都零差异）{clean}，仅 R₀ 与 TS 零差异 {r0_clean}（含阶段有差异的），解析失败 {errors}；登记内差异 {registered}，登记外差异 {unregistered}",
        files.len()
    );
    println!("时间线卡片对拍 {p2_games} 局，共 {p2_cards} 张");
    println!("评分对拍 {p3_games} 局，共 {p3_players} 人");
    for (path, s) in &by_path {
        println!(
            "  [{}] {path} ×{}  例：{}",
            s.registered.unwrap_or("未登记"),
            s.count,
            s.example
        );
    }
    for ((stage, tag), by_golden) in &transitions {
        let total: usize = by_golden.values().sum();
        println!("  [{stage} 转换] {tag} ×{total}  各黄金：{by_golden:?}");
    }
    if old_version > 0 {
        println!("旧版本黄金 {old_version} 份（只比到该版本有的段）");
    }
    golden_exit_code(unregistered, errors, old_version, allow_old)
}

/// 黄金文件的 `version` 低于 [`GOLDEN_VERSION`]（缺失按 0 算，`check_golden` 另行报错）
fn is_old_golden(golden: &Value) -> bool {
    golden["version"].as_u64().unwrap_or(0) < GOLDEN_VERSION
}

/// 黄金目录模式退出码：有登记外差异 / 解析失败 / （未 `--allow-old` 时的）旧版本黄金则为 1
fn golden_exit_code(
    unregistered: usize,
    errors: usize,
    old_version: usize,
    allow_old: bool,
) -> i32 {
    if unregistered > 0 || errors > 0 || (old_version > 0 && !allow_old) {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn should_fail_on_old_goldens_unless_allowed() {
        assert_eq!(golden_exit_code(0, 0, 0, false), 0);
        assert_eq!(golden_exit_code(0, 0, 3, false), 1);
        assert_eq!(golden_exit_code(0, 0, 3, true), 0);
        assert_eq!(golden_exit_code(1, 0, 3, true), 1);
        assert_eq!(golden_exit_code(0, 1, 0, true), 1);
    }

    #[test]
    fn should_not_merge_unregistered_diff_into_registered_row_on_same_path() {
        let diff = |registered| Diff {
            path: "snapshot.players[3].teamPosition".to_string(),
            expected: json!("TOP"),
            actual: json!("MIDDLE"),
            registered,
        };
        for stage in [None, Some("P3-L1")] {
            let mut by_path = BTreeMap::new();
            for d in [diff(Some("P1-F1")), diff(None)] {
                match stage {
                    None => record(&mut by_path, "g", &d),
                    Some(st) => record_stage(&mut by_path, "g", st, &d),
                }
            }
            let unregistered: usize = by_path
                .values()
                .filter(|s| s.registered.is_none())
                .map(|s| s.count)
                .sum();
            assert_eq!(by_path.len(), 2, "登记内与登记外必须分两行");
            assert_eq!(unregistered, 1);
        }
    }

    #[test]
    fn should_detect_old_golden_version() {
        assert!(is_old_golden(&json!({"version": GOLDEN_VERSION - 1})));
        assert!(!is_old_golden(&json!({"version": GOLDEN_VERSION})));
    }
}

fn sgp_smoke(file: &Path, limit: usize) -> i32 {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读文件失败 {}: {e}", file.display());
            return 2;
        }
    };
    let names = NameTable::default();
    let (mut games, mut bad_lines, mut violations) = (0usize, 0usize, 0usize);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if games >= limit {
            break;
        }
        let Ok(summary) = serde_json::from_str::<SgpSummary>(line) else {
            bad_lines += 1;
            continue;
        };
        games += 1;
        let snap = build_snapshot(&from_sgp(&summary, None, &names));
        if snap.players.len() != summary.participants.len() {
            violations += 1;
            eprintln!(
                "[人数] {}: 快照 {} ≠ SUMMARY {}",
                summary.game_id,
                snap.players.len(),
                summary.participants.len()
            );
            continue;
        }
        if !snap.mode_context.has_lanes {
            continue;
        }
        for (p, sp) in snap.players.iter().zip(&summary.participants) {
            let truth = sp
                .team_position
                .as_deref()
                .and_then(TeamPosition::parse_lane);
            if truth.is_some_and(|t| t != p.team_position) {
                violations += 1;
                eprintln!(
                    "[分路] {} pid {}: 真值 {truth:?} 快照 {:?}",
                    summary.game_id, p.participant_id, p.team_position
                );
            }
        }
    }
    println!("SGP 冒烟 {games} 局（坏行 {bad_lines}）：违例 {violations}");
    if games == 0 {
        eprintln!("[失败] 一局都没解析成功（空文件或全是坏行），冒烟不能算通过");
        return 1;
    }
    if bad_lines > 0 {
        eprintln!("[失败] 有 {bad_lines} 行无法解析为 SgpSummary，冒烟不能算通过");
        return 1;
    }
    if violations > 0 {
        1
    } else {
        0
    }
}
