//! # 评测语料（`scripts/ai-eval/fixtures/`，不入库）
//!
//! 格式同 TS `capture.mjs`：
//! - `games/<gameId>.json`：`{ platformId, game, details? }`——`game` 为 LCU 对局（顶层 participants / 身份只留本人，
//!   `gameDetail` 为 10 人完整数据）；`details` 为 SGP DETAILS 原文（导入的语料没有）
//! - `slim/<gameId>.json`：裁剪时间线；拉不到时间线的局没有
//! - `index.json`：`[{ gameId, queueId, win, durationSec }]`；`champions.json`：`[{ value, label }]`；`items.json`：LCU 物品表
//!
//! 文件名即 gameId，错误信息因此不带路径；serde 错误原文可能引用数据片段，也不带。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ai_review::REMAKE_MAX_SECONDS;
use crate::lcu::api::timeline::SlimTimeline;
use crate::match_analysis::NameTable;

/// 语料默认目录（相对 crate 目录 `src-tauri/`，与工作目录无关）
pub const DEFAULT_FIXTURES_DIR: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/ai-eval/fixtures");
/// 结果默认目录（相对 crate 目录 `src-tauri/`，与工作目录无关）
pub const DEFAULT_RESULTS_DIR: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/ai-eval/results");

/// `index.json` 的一项
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IndexEntry {
    pub game_id: i64,
    pub queue_id: i64,
    pub win: bool,
    pub duration_sec: i64,
}

/// `champions.json` 的一项（同 app `get_champion_options`）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ChampionOption {
    pub value: i64,
    pub label: String,
}

/// `games/<gameId>.json`
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GameFile {
    pub platform_id: String,
    pub game: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// 一个语料目录
#[derive(Debug, Clone)]
pub struct Corpus {
    dir: PathBuf,
}

fn read_json<T: DeserializeOwned>(path: &Path, what: &str) -> Result<T, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读{what}失败：{}", e.kind()))?;
    serde_json::from_str(&text).map_err(|_| format!("{what}不是合法 JSON 或格式不符"))
}

fn write_json_file<T: Serialize + ?Sized>(
    path: &Path,
    v: &T,
    pretty: bool,
    what: &str,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("建目录失败（{what}）：{}", e.kind()))?;
    }
    let text = if pretty {
        serde_json::to_string_pretty(v)
    } else {
        serde_json::to_string(v)
    }
    .map_err(|_| format!("{what}序列化失败"))?;
    // 先写同目录临时文件再 rename：中途失败不会留下半截文件
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp_name);
    std::fs::write(&tmp, text).map_err(|e| format!("写{what}失败：{}", e.kind()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("写{what}失败：{}", e.kind())
    })
}

impl Corpus {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Corpus { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn game_path(&self, game_id: i64) -> PathBuf {
        self.dir.join("games").join(format!("{game_id}.json"))
    }

    fn slim_path(&self, game_id: i64) -> PathBuf {
        self.dir.join("slim").join(format!("{game_id}.json"))
    }

    pub fn index(&self) -> Result<Vec<IndexEntry>, String> {
        read_json(&self.dir.join("index.json"), " index.json ")
    }

    pub fn champions(&self) -> Result<Vec<ChampionOption>, String> {
        read_json(&self.dir.join("champions.json"), " champions.json ")
    }

    /// 英雄 id → 中文名
    pub fn champion_map(&self) -> Result<HashMap<i64, String>, String> {
        Ok(self
            .champions()?
            .into_iter()
            .map(|c| (c.value, c.label))
            .collect())
    }

    /// 快照用的名称表（同 TS 运行器 mock 的 `get_champion_options`）
    pub fn names(&self) -> Result<NameTable, String> {
        Ok(NameTable::new(self.champion_map()?))
    }

    pub fn game(&self, game_id: i64) -> Result<GameFile, String> {
        read_json(&self.game_path(game_id), "对局文件")
    }

    /// 裁剪时间线；文件不存在为 `None`
    pub fn slim(&self, game_id: i64) -> Result<Option<SlimTimeline>, String> {
        let p = self.slim_path(game_id);
        if !p.exists() {
            return Ok(None);
        }
        read_json(&p, "时间线文件").map(Some)
    }

    pub fn write_game(&self, game_id: i64, f: &GameFile) -> Result<(), String> {
        write_json_file(&self.game_path(game_id), f, false, "对局文件")
    }

    pub fn write_slim(&self, game_id: i64, s: &SlimTimeline) -> Result<(), String> {
        write_json_file(&self.slim_path(game_id), s, false, "时间线文件")
    }

    /// `index.json`（同 TS 两空格缩进）
    pub fn write_index(&self, entries: &[IndexEntry]) -> Result<(), String> {
        write_json_file(&self.dir.join("index.json"), entries, true, " index.json ")
    }

    pub fn write_champions(&self, list: &[ChampionOption]) -> Result<(), String> {
        write_json_file(
            &self.dir.join("champions.json"),
            list,
            false,
            " champions.json ",
        )
    }

    /// 语料根目录下的其他 JSON（如 `items.json`）
    pub fn write_json(&self, name: &str, v: &Value) -> Result<(), String> {
        write_json_file(&self.dir.join(name), v, false, name)
    }
}

/// 一次导入的计数
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportStats {
    pub imported: usize,
    pub with_timeline: usize,
    /// 时长 < 300 秒（重开局）
    pub skipped_short: usize,
    /// gameId 与前面的文件重复（保留第一个，同 capture.mjs）
    pub skipped_duplicate: usize,
    /// 不是 JSON / 缺 gameId / 时间线解析失败
    pub skipped_bad: usize,
    /// 队列 → 局数
    pub queues: BTreeMap<i64, usize>,
}

/// 语料目录里允许存在的条目（替换目标前的安全检查：出现其他东西说明 `--out` 可能指错了）
const KNOWN_ENTRIES: &[&str] = &[
    "index.json",
    "champions.json",
    "items.json",
    "games",
    "slim",
];

fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(format!(".{suffix}-{}", std::process::id()));
    PathBuf::from(name)
}

/// 目标目录不存在、为空、或只含语料文件才允许被整体替换
fn check_replaceable(dir: &Path) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let rd = std::fs::read_dir(dir).map_err(|e| format!("读目标目录失败：{}", e.kind()))?;
    for e in rd.flatten() {
        let known = e
            .file_name()
            .to_str()
            .is_some_and(|n| KNOWN_ENTRIES.contains(&n));
        if !known {
            return Err("目标目录含语料以外的文件，拒绝替换（--out 是否指错了？）".into());
        }
    }
    Ok(())
}

/// 导入并**整体替换**目标语料目录（旧的 `games/`、`slim/` 等不会残留）。
///
/// 先在 `<out>.tmp-<pid>` 里建好整套语料，成功后才把旧目录改名为 `<out>.old-<pid>`、
/// 临时目录改名为 `<out>`、再删旧目录；失败时删除临时目录，目标保持原样。
/// 目标里有语料以外的文件时拒绝替换。
pub fn import_corpus(src: &Path, out: &Corpus) -> Result<ImportStats, String> {
    check_replaceable(out.dir())?;
    let tmp = sibling(out.dir(), "tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    let built = import_into(src, &Corpus::new(&tmp));
    let stats = match built {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };
    let old = sibling(out.dir(), "old");
    let _ = std::fs::remove_dir_all(&old);
    let had_old = out.dir().exists();
    if had_old {
        if let Err(e) = std::fs::rename(out.dir(), &old) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("替换目标目录失败：{}", e.kind()));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, out.dir()) {
        if had_old {
            let _ = std::fs::rename(&old, out.dir());
        }
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!("替换目标目录失败：{}", e.kind()));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&old);
    }
    Ok(stats)
}

/// 把 scratchpad 的 `{ game, slim }` 语料目录（如本人 50 局 `parity-corpus/`）转成评测语料。
///
/// - 每个 `*.json`（`champions.json` 除外）一局，按文件名排序；`game` 为 app 序列化的 `Game`（顶层只有本人）
/// - 时长 < 300 秒跳过；坏文件跳过并计数；`slim` 为 null 时只写对局文件
/// - 同 gameId 只留第一个，重复的计 `skipped_duplicate`
/// - `index.json` 重写为本次导入的局；`champions.json` 原样转存（源里没有则报错）
fn import_into(src: &Path, out: &Corpus) -> Result<ImportStats, String> {
    let champions: Vec<ChampionOption> =
        read_json(&src.join("champions.json"), "源 champions.json ")?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(src)
        .map_err(|e| format!("读源目录失败：{}", e.kind()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && p.file_name().is_some_and(|n| n != "champions.json")
        })
        .collect();
    files.sort();
    let mut stats = ImportStats::default();
    let mut index = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for path in files {
        let Ok(v) = read_json::<Value>(&path, "语料文件") else {
            stats.skipped_bad += 1;
            continue;
        };
        let game = &v["game"];
        let Some(game_id) = game["gameId"].as_i64() else {
            stats.skipped_bad += 1;
            continue;
        };
        if !seen.insert(game_id) {
            stats.skipped_duplicate += 1;
            continue;
        }
        let duration = game["gameDuration"].as_i64().unwrap_or(0);
        if duration < REMAKE_MAX_SECONDS {
            stats.skipped_short += 1;
            continue;
        }
        let slim = match &v["slim"] {
            Value::Null => None,
            s => match serde_json::from_value::<SlimTimeline>(s.clone()) {
                Ok(t) => Some(t),
                Err(_) => {
                    stats.skipped_bad += 1;
                    continue;
                }
            },
        };
        let queue_id = game["queueId"].as_i64().unwrap_or(0);
        out.write_game(
            game_id,
            &GameFile {
                platform_id: game["platformId"].as_str().unwrap_or_default().to_string(),
                game: game.clone(),
                details: None,
            },
        )?;
        if let Some(s) = &slim {
            out.write_slim(game_id, s)?;
            stats.with_timeline += 1;
        }
        index.push(IndexEntry {
            game_id,
            queue_id,
            win: game["participants"][0]["stats"]["win"]
                .as_bool()
                .unwrap_or(false),
            duration_sec: duration,
        });
        stats.imported += 1;
        *stats.queues.entry(queue_id).or_default() += 1;
    }
    out.write_index(&index)?;
    out.write_champions(&champions)?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    // src/ai_review/eval/ 往上四级是 rank-analysis-app/
    const REG_A: &str = include_str!(
        "../../../../src/services/ai/shared/scoring/__tests__/fixtures/regression-a.json"
    );
    const REG_B: &str = include_str!(
        "../../../../src/services/ai/shared/scoring/__tests__/fixtures/regression-b.json"
    );

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aie-corpus-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 源目录：回归局 A（gameId 1）、B（gameId 2）、一局 200 秒短局（gameId 3）、一个坏文件、英雄表
    fn source(root: &Path) -> PathBuf {
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("1.json"), REG_A).unwrap();
        std::fs::write(src.join("2.json"), REG_B).unwrap();
        let mut short: Value = serde_json::from_str(REG_A).unwrap();
        short["game"]["gameId"] = serde_json::json!(3);
        short["game"]["gameDuration"] = serde_json::json!(200);
        std::fs::write(src.join("3.json"), short.to_string()).unwrap();
        std::fs::write(src.join("bad.json"), "{不是 JSON").unwrap();
        std::fs::write(
            src.join("champions.json"),
            r#"[{"value":145,"label":"卡莎"},{"value":64,"label":"盲僧"}]"#,
        )
        .unwrap();
        src
    }

    #[test]
    fn import_converts_scratchpad_corpus_and_skips_short_and_bad() {
        let root = tmp("import");
        let src = source(&root);
        let out = Corpus::new(root.join("fixtures"));
        let s = import_corpus(&src, &out).unwrap();
        assert_eq!(
            (s.imported, s.with_timeline, s.skipped_short, s.skipped_bad),
            (2, 2, 1, 1)
        );
        assert_eq!(s.queues.get(&420), Some(&2));
        let a: Value = serde_json::from_str(REG_A).unwrap();
        let b: Value = serde_json::from_str(REG_B).unwrap();
        let entry = |v: &Value| IndexEntry {
            game_id: v["game"]["gameId"].as_i64().unwrap(),
            queue_id: v["game"]["queueId"].as_i64().unwrap(),
            win: v["game"]["participants"][0]["stats"]["win"]
                .as_bool()
                .unwrap(),
            duration_sec: v["game"]["gameDuration"].as_i64().unwrap(),
        };
        assert_eq!(out.index().unwrap(), vec![entry(&a), entry(&b)]);
        let g1 = out.game(1).unwrap();
        assert_eq!(g1.platform_id, "ANON");
        assert_eq!(g1.game, a["game"]);
        assert!(g1.details.is_none());
        let raw = std::fs::read_to_string(out.dir().join("games").join("1.json")).unwrap();
        assert!(!raw.contains("\"details\""));
        let slim = out.slim(1).unwrap().expect("应有时间线");
        assert_eq!(slim.participants.len(), 10);
        assert!(out.slim(3).unwrap().is_none());
        assert_eq!(out.champions().unwrap().len(), 2);
    }

    #[test]
    fn names_come_from_champions_json() {
        let root = tmp("names");
        let c = Corpus::new(&root);
        assert!(c.names().is_err(), "缺 champions.json 应报错");
        c.write_champions(&[ChampionOption {
            value: 145,
            label: "卡莎".into(),
        }])
        .unwrap();
        assert_eq!(
            c.champion_map().unwrap().get(&145).map(String::as_str),
            Some("卡莎")
        );
        assert!(c.names().is_ok());
    }

    #[test]
    fn errors_do_not_leak_game_ids() {
        let root = tmp("leak");
        let c = Corpus::new(&root);
        let e = c.game(301_234_567_890).unwrap_err();
        assert!(!e.contains("301234567890"), "{e}");
        std::fs::create_dir_all(root.join("slim")).unwrap();
        std::fs::write(root.join("slim").join("301234567890.json"), "{坏").unwrap();
        let e = c.slim(301_234_567_890).unwrap_err();
        assert!(!e.contains("301234567890"), "{e}");
    }

    fn game_with(v: &str, id: i64, slim: Value) -> String {
        let mut x: Value = serde_json::from_str(v).unwrap();
        x["game"]["gameId"] = serde_json::json!(id);
        x["slim"] = slim;
        x.to_string()
    }

    fn champs(src: &Path) {
        std::fs::write(src.join("champions.json"), r#"[{"value":1,"label":"甲"}]"#).unwrap();
    }

    #[test]
    fn null_slim_imports_without_slim_file_and_bad_slim_counts_as_bad() {
        let root = tmp("slim");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        champs(&src);
        std::fs::write(src.join("1.json"), game_with(REG_A, 1, Value::Null)).unwrap();
        std::fs::write(
            src.join("2.json"),
            game_with(REG_B, 2, serde_json::json!("坏")),
        )
        .unwrap();
        let out = Corpus::new(root.join("fixtures"));
        let s = import_corpus(&src, &out).unwrap();
        assert_eq!((s.imported, s.with_timeline, s.skipped_bad), (1, 0, 1));
        assert!(out.game(1).is_ok());
        assert!(out.slim(1).unwrap().is_none());
        assert!(out.game(2).is_err());
    }

    #[test]
    fn duplicate_game_id_keeps_first() {
        let root = tmp("dup");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        champs(&src);
        std::fs::write(src.join("a.json"), game_with(REG_A, 7, Value::Null)).unwrap();
        std::fs::write(src.join("b.json"), game_with(REG_B, 7, Value::Null)).unwrap();
        let out = Corpus::new(root.join("fixtures"));
        let s = import_corpus(&src, &out).unwrap();
        assert_eq!((s.imported, s.skipped_duplicate), (1, 1));
        let a: Value = serde_json::from_str(REG_A).unwrap();
        assert_eq!(
            out.game(7).unwrap().game["participants"],
            a["game"]["participants"]
        );
    }

    #[test]
    fn reimport_replaces_whole_corpus() {
        let root = tmp("reimport");
        let out = Corpus::new(root.join("fixtures"));
        // 旧语料：局 9（带时间线）与局 1 的 slim
        let old = GameFile {
            platform_id: "X".into(),
            game: serde_json::json!({"gameId": 9}),
            details: None,
        };
        out.write_game(9, &old).unwrap();
        out.write_json("items.json", &serde_json::json!([]))
            .unwrap();
        let a: Value = serde_json::from_str(REG_A).unwrap();
        let slim: SlimTimeline = serde_json::from_value(a["slim"].clone()).unwrap();
        out.write_slim(9, &slim).unwrap();
        out.write_slim(1, &slim).unwrap();
        // 新源：局 1 无 slim
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        champs(&src);
        std::fs::write(src.join("1.json"), game_with(REG_A, 1, Value::Null)).unwrap();
        import_corpus(&src, &out).unwrap();
        assert!(out.game(9).is_err());
        assert!(out.slim(9).unwrap().is_none());
        assert!(out.slim(1).unwrap().is_none(), "旧 slim 不应残留");
        assert!(out.game(1).is_ok());
        assert!(!out.dir().join("items.json").exists());
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-") || n.contains(".old-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn failed_import_leaves_target_untouched() {
        let root = tmp("fail");
        let out = Corpus::new(root.join("fixtures"));
        let old = GameFile {
            platform_id: "X".into(),
            game: serde_json::json!({"gameId": 9}),
            details: None,
        };
        out.write_game(9, &old).unwrap();
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("1.json"), game_with(REG_A, 1, Value::Null)).unwrap();
        assert!(import_corpus(&src, &out).is_err(), "源缺 champions.json");
        assert_eq!(out.game(9).unwrap(), old);
        assert!(!root.join("fixtures").join("index.json").exists());
        let tmps = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(tmps, 0);
    }

    #[test]
    fn empty_source_imports_nothing() {
        let root = tmp("empty");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        champs(&src);
        let out = Corpus::new(root.join("fixtures"));
        let s = import_corpus(&src, &out).unwrap();
        assert_eq!(s.imported, 0);
        assert!(out.index().unwrap().is_empty());
        assert_eq!(out.champions().unwrap().len(), 1);
    }

    #[test]
    fn refuses_to_replace_dir_with_unrecognised_files() {
        let root = tmp("refuse");
        let target = root.join("fixtures");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("notes.txt"), "别删").unwrap();
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        champs(&src);
        let e = import_corpus(&src, &Corpus::new(&target)).unwrap_err();
        assert!(e.contains("拒绝"), "{e}");
        assert!(target.join("notes.txt").exists());
    }
}
