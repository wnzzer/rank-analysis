//! 局内 / 选人 AI 分析对拍（3c-1）：
//!   cargo run --example ai_game_parity -- --emit-inputs <目录>   写出合成输入（TS 生成器读）
//!   cargo run --example ai_game_parity -- <黄金目录>              逐份比对
//! 只有合成数据，文件名直接打印；差异只报字段与行号。
//!
//! 退出码：0 全部一致；1 有差异或单份读取 / 解析失败；2 用法错误或目录里没有黄金

use std::path::Path;

use rank_analysis_lib::ai_game::parity::{check_golden, check_golden_set, synthetic_inputs};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, dir] if flag == "--emit-inputs" => emit(Path::new(dir)),
        [dir] => compare(Path::new(dir)),
        _ => {
            eprintln!("用法：ai_game_parity [--emit-inputs] <目录>");
            std::process::exit(2);
        }
    }
}

fn emit(dir: &Path) {
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("建目录失败: {e}");
        std::process::exit(2);
    }
    let inputs = synthetic_inputs();
    for inp in &inputs {
        let path = dir.join(format!("{}.input.json", inp.name));
        if let Err(e) = std::fs::write(&path, inp.to_json().to_string()) {
            eprintln!("写 {} 失败: {e}", inp.name);
            std::process::exit(1);
        }
    }
    println!("写出 {} 份输入", inputs.len());
}

fn compare(dir: &Path) {
    let mut files: Vec<_> = match std::fs::read_dir(dir) {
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
    let mut loaded: Vec<(String, serde_json::Value)> = Vec::new();
    for f in &files {
        let stem = f
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .trim_end_matches(".golden.json")
            .to_string();
        let result = std::fs::read_to_string(f)
            .map_err(|e| format!("读取失败（{:?}）", e.kind()))
            .and_then(|s| {
                serde_json::from_str::<serde_json::Value>(&s)
                    .map_err(|e| format!("JSON 解析失败（{:?}）", e.classify()))
            })
            .and_then(|g| {
                let r = check_golden(&g);
                loaded.push((stem.clone(), g));
                r
            });
        match result {
            Ok(d) if d.is_empty() => ok += 1,
            Ok(d) => {
                bad += 1;
                println!("{stem}: {}", d.join("；"));
            }
            Err(e) => {
                bad += 1;
                println!("{stem}: {e}");
            }
        }
    }
    // 与 `cargo test` 同一个集合检查：份数、名字集合、input 与当前合成输入一致
    let set_issues = check_golden_set(&loaded);
    for i in &set_issues {
        println!("集合检查：{i}");
    }
    println!("共 {} 份黄金：一致 {ok}，不一致 {bad}", files.len());
    let bad = bad + set_issues.len();
    if bad > 0 {
        std::process::exit(1);
    }
}
