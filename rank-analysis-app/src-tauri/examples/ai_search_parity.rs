//! 对局搜索对拍（3c-2）：
//!   cargo run --example ai_search_parity -- --emit-inputs <目录>   写出合成输入（TS 生成器读）
//!   cargo run --example ai_search_parity -- <黄金目录>              逐份比对 + 输入集合校验
//! 只有合成数据，文件名直接打印；差异只报字段与行号。
//!
//! 退出码：0 全部一致；1 有差异 / 单份读取解析失败 / 输入集合不符；2 用法错误或目录里没有黄金

use std::path::Path;

use rank_analysis_lib::ai_search::parity::{
    check_golden, check_golden_name, check_input_set, synthetic_inputs,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, dir] if flag == "--emit-inputs" => emit(Path::new(dir)),
        [dir] => compare(Path::new(dir)),
        _ => {
            eprintln!("用法：ai_search_parity [--emit-inputs] <目录>");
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
        if let Err(e) = std::fs::write(
            dir.join(format!("{}.input.json", inp.name)),
            inp.to_json().to_string(),
        ) {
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
    let mut seen: Vec<(String, serde_json::Value)> = vec![];
    for f in &files {
        let stem = f
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .trim_end_matches(".golden.json")
            .to_string();
        let parsed = std::fs::read_to_string(f)
            .map_err(|e| format!("读取失败（{:?}）", e.kind()))
            .and_then(|s| {
                serde_json::from_str::<serde_json::Value>(&s)
                    .map_err(|e| format!("JSON 解析失败（{:?}）", e.classify()))
            });
        let result = parsed.and_then(|g| {
            seen.push((
                g["name"].as_str().unwrap_or("").to_string(),
                g["input"].clone(),
            ));
            check_golden_name(&stem, &g)?;
            check_golden(&g)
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
    if let Err(e) = check_input_set(&seen) {
        bad += 1;
        println!("输入集合：{e}");
    }
    println!("共 {} 份黄金：一致 {ok}，不一致 {bad}", files.len());
    if bad > 0 {
        std::process::exit(1);
    }
}
