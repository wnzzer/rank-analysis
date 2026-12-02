//! R₀ 对拍比较器（规格「两阶段验收 / R₀」），子项目 2 随 TS 脚本一起删除。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example baseline_compare -- <期望.json> <实际.json> [--ignore <JSON 指针>]...
//!       逐键比较；数值容差 1e-9（写死），两侧都是整数时逐值相等；`--ignore /meta/builtAt` 跳过构建时间
//!   cargo run --release --example baseline_compare -- --top-changes <N> <R₀ baseline.json> <R₁ baseline.json>
//!       报告：每格均值变化最大的 N 格（以 R₀ 标准差为单位）与格子集合增减，不设门槛
//!
//! 退出码：0 一致（或报告已出）；1 不一致或读取失败；2 用法错误

use rank_analysis_lib::match_analysis::baseline_build::compare::{
    cell_set_changes, compare_json_report, top_mean_changes, PARITY_TOL,
};
use rank_analysis_lib::match_analysis::js::js_to_fixed;
use rank_analysis_lib::match_analysis::scoring::baseline::Baseline;
use serde_json::Value;

const USAGE: &str = "用法：baseline_compare <期望.json> <实际.json> [--ignore <JSON 指针>]...\n      baseline_compare --top-changes <N> <R₀ baseline.json> <R₁ baseline.json>";
/// 最多打印的差异条数
const SHOW: usize = 20;

fn main() {
    std::process::exit(run(&std::env::args().skip(1).collect::<Vec<_>>()));
}

fn read_json(p: &str) -> Result<Value, String> {
    std::fs::read_to_string(p)
        .map_err(|e| format!("读 {p} 失败: {e}"))
        .and_then(|t| serde_json::from_str(&t).map_err(|e| format!("解析 {p} 失败: {e}")))
}

fn run(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("--top-changes") {
        return top_changes(&args[1..]);
    }
    let mut files: Vec<&str> = Vec::new();
    let mut ignore: Vec<&str> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ignore" => match it.next() {
                Some(p) if p.starts_with('/') => ignore.push(p),
                Some(p) => {
                    eprintln!("--ignore 指针 {p:?} 非法：必须以 / 开头（Git Bash 下请设 MSYS_NO_PATHCONV=1）\n{USAGE}");
                    return 2;
                }
                None => {
                    eprintln!("{USAGE}");
                    return 2;
                }
            },
            s if s.starts_with("--") => {
                eprintln!("{USAGE}");
                return 2;
            }
            s => files.push(s),
        }
    }
    let [expected, actual] = files.as_slice() else {
        eprintln!("{USAGE}");
        return 2;
    };
    let (e, a) = match (read_json(expected), read_json(actual)) {
        (Ok(e), Ok(a)) => (e, a),
        (Err(x), _) | (_, Err(x)) => {
            eprintln!("{x}");
            return 1;
        }
    };
    let report = compare_json_report(&e, &a, &ignore);
    let diffs = report.diffs;
    if diffs.is_empty() {
        println!("一致（数值容差 {PARITY_TOL:e}）");
        for (p, n) in ignore.iter().zip(&report.skipped) {
            println!("忽略 {p}：跳过 {} 个叶子值", n.unwrap_or(0));
        }
        return 0;
    }
    eprintln!("[不一致] {} 处，前 {SHOW} 处：", diffs.len());
    for d in diffs.iter().take(SHOW) {
        eprintln!("  {d}");
    }
    1
}

fn top_changes(args: &[String]) -> i32 {
    let (Some(n), Some(r0), Some(r1), None) = (
        args.first().and_then(|n| n.parse::<usize>().ok()),
        args.get(1),
        args.get(2),
        args.get(3),
    ) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let load = |p: &str| -> Result<Baseline, String> {
        serde_json::from_value(read_json(p)?).map_err(|e| format!("{p} 不是基准库: {e}"))
    };
    let (b0, b1) = match (load(r0), load(r1)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(x), _) | (_, Err(x)) => {
            eprintln!("{x}");
            return 1;
        }
    };
    let (only0, only1) = cell_set_changes(&b0, &b1);
    println!(
        "格子数 R₀ {} → R₁ {}（只在 R₀ {only0}，只在 R₁ {only1}）",
        b0.cells.len(),
        b1.cells.len()
    );
    println!("| 格子 | 指标 | R₀ 均值 | R₁ 均值 | 变化（R₀ 标准差倍数） |");
    println!("|---|---|---|---|---|");
    for c in top_mean_changes(&b0, &b1, n) {
        println!(
            "| {} | {} | {} | {} | {} |",
            c.cell,
            c.metric,
            js_to_fixed(c.before, 4),
            js_to_fixed(c.after, 4),
            js_to_fixed(c.shift_in_std, 2)
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn should_exit_by_comparison_result() {
        let dir = std::env::temp_dir().join(format!("bb-compare-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("a.json"), dir.join("b.json"), dir.join("c.json"));
        std::fs::write(&a, r#"{"meta":{"builtAt":"x"},"n":1}"#).unwrap();
        std::fs::write(&b, r#"{"meta":{"builtAt":"y"},"n":1}"#).unwrap();
        std::fs::write(&c, r#"{"meta":{"builtAt":"y"},"n":2}"#).unwrap();
        let (a, b, c) = (
            a.to_string_lossy(),
            b.to_string_lossy(),
            c.to_string_lossy(),
        );
        assert_eq!(run(&args(&[&a, &b, "--ignore", "/meta/builtAt"])), 0);
        assert_eq!(run(&args(&[&a, &b])), 1);
        assert_eq!(run(&args(&[&a, &c, "--ignore", "/meta/builtAt"])), 1);
        assert_eq!(run(&args(&[&a])), 2);
        assert_eq!(run(&args(&[&a, &b, "--tol", "1"])), 2);
        assert_eq!(run(&args(&[&a, &c, "--ignore", ""])), 2);
        assert_eq!(run(&args(&[&a, &c, "--ignore", "meta/builtAt"])), 2);
        assert_eq!(run(&args(&[&a, &b, "--ignore", "/meta/builtat"])), 1);
        assert_eq!(run(&args(&[&a, &a, "--ignore", "/n"])), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
