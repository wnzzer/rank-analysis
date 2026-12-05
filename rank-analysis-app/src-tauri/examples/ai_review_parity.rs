//! AI 复盘对拍：逐份比较 Rust 与 TS 黄金（提示词 / 后处理），子项目 2 删除。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --example ai_review_parity -- <黄金目录>
//! 匿名黄金（regression*/synthetic*/postprocess）打印文件名，个人黄金只打印序号；差异只报路径与行号，不打印正文。
//!
//! 退出码：0 全部一致；1 有差异或单份读取 / 解析失败；2 用法错误或目录里没有黄金

use std::path::Path;

use rank_analysis_lib::ai_review::parity::{check_golden, is_anonymous};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = args.first() else {
        eprintln!("用法：ai_review_parity <黄金目录>");
        std::process::exit(2);
    };
    let mut files: Vec<_> = match std::fs::read_dir(Path::new(dir)) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with(".golden.json"))
            .collect(),
        Err(e) => {
            eprintln!("读黄金目录失败: {e}");
            std::process::exit(2);
        }
    };
    files.sort();
    if files.is_empty() {
        eprintln!("目录下没有 *.golden.json");
        std::process::exit(2);
    }
    let (mut ok, mut bad) = (0usize, 0usize);
    for (i, f) in files.iter().enumerate() {
        let stem = f
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .trim_end_matches(".golden.json")
            .to_string();
        let label = if is_anonymous(&stem) {
            stem.clone()
        } else {
            format!("#{i}")
        };
        let result = std::fs::read_to_string(f)
            .map_err(|e| format!("读取失败（{:?}）", e.kind()))
            .and_then(|s| {
                // serde 原文可能引用个人黄金里的值：只报错误类别与行列
                serde_json::from_str::<serde_json::Value>(&s).map_err(|e| {
                    format!(
                        "JSON 解析失败（{:?}，第 {} 行第 {} 列）",
                        e.classify(),
                        e.line(),
                        e.column()
                    )
                })
            })
            .and_then(|g| check_golden(&g));
        match result {
            Ok(diffs) if diffs.is_empty() => ok += 1,
            Ok(diffs) => {
                bad += 1;
                println!("✗ {label}：{} 处差异", diffs.len());
                for d in diffs.iter().take(10) {
                    println!("    {d}");
                }
            }
            Err(e) => {
                bad += 1;
                println!("✗ {label}：{e}");
            }
        }
    }
    println!("共 {} 份黄金：一致 {ok}，不一致 {bad}", files.len());
    std::process::exit(if bad == 0 { 0 } else { 1 });
}
