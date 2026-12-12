//! 标签建议对拍（3c-2）：
//!   cargo run --example ai_tags_parity -- --emit-inputs <目录>   写出合成输入（TS 生成器读）
//!   cargo run --example ai_tags_parity -- <黄金目录>              逐份比对 + 输入集合校验 + 词库黄金
//! 只有合成数据，文件名直接打印；差异只报字段与行号。
//!
//! 退出码：0 全部一致；1 有差异 / 单份读取解析失败 / 输入集合不符 / 词库黄金不符或缺失；2 用法错误或目录里没有黄金

use std::path::Path;

use rank_analysis_lib::ai_tags::parity::{
    check_golden, check_golden_name, check_input_set, check_vocab_golden, synthetic_inputs,
    VOCAB_GOLDEN,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, dir] if flag == "--emit-inputs" => emit(Path::new(dir)),
        [dir] => compare(Path::new(dir)),
        _ => {
            eprintln!("用法：ai_tags_parity [--emit-inputs] <目录>");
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

fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    std::fs::read_to_string(path)
        .map_err(|e| format!("读取失败（{:?}）", e.kind()))
        .and_then(|s| {
            serde_json::from_str(&s).map_err(|e| format!("JSON 解析失败（{:?}）", e.classify()))
        })
}

fn compare(dir: &Path) {
    let mut files: Vec<_> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                n.ends_with(".golden.json") && n != VOCAB_GOLDEN
            })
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
        let result = read_json(f).and_then(|g| {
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
    let vocab = match read_json(&dir.join(VOCAB_GOLDEN)).and_then(|g| check_vocab_golden(&g)) {
        Ok(d) if d.is_empty() => "词库黄金一致".to_string(),
        Ok(d) => {
            bad += 1;
            format!("词库黄金不一致：{}", d.join("；"))
        }
        Err(e) => {
            bad += 1;
            format!("词库黄金：{e}")
        }
    };
    println!(
        "共 {} 份黄金：一致 {ok}，不一致 {bad}；{vocab}",
        files.len()
    );
    if bad > 0 {
        std::process::exit(1);
    }
}
