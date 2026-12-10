//! # AI 复盘缓存（取代 TS `stage2Cache.ts` 的 localStorage）
//!
//! 文件 `<数据目录>/ai-review-cache.json`：`{ "v": 1, "entries": [{ "key", "t", "markdown" }] }`，
//! `t` 为最近访问毫秒，超过 [`CACHE_LIMIT`] 条按 `t` 淘汰最旧。缓存原始模型输出，命中时再清洗。
//! 文件损坏 / 版本不符当作空、下次写入覆盖；写入为临时文件 + rename；任何 IO 错误只记日志，不抛给调用方。
//! 空串视为未命中（TS `if (cachedMarkdown)`）。日志不含 key / 正文（key 带 gameId）。

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

/// 缓存文件名
pub const CACHE_FILE: &str = "ai-review-cache.json";
/// 条目上限（同 TS `STAGE2_CACHE_LIMIT`）
pub const CACHE_LIMIT: usize = 100;
/// 文件格式版本
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
struct Entry {
    key: String,
    t: u64,
    markdown: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
struct CacheFile {
    v: u32,
    entries: Vec<Entry>,
}

/// 一个缓存文件；进程内互斥（多个详情窗共用同一进程）
pub struct ReviewCache {
    path: PathBuf,
    lock: Mutex<()>,
}

impl ReviewCache {
    /// 指向某个文件（不创建）
    pub fn new(path: PathBuf) -> Self {
        ReviewCache {
            path,
            lock: Mutex::new(()),
        }
    }

    fn empty() -> CacheFile {
        CacheFile {
            v: VERSION,
            entries: vec![],
        }
    }

    fn load(&self) -> CacheFile {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return Self::empty();
        };
        match serde_json::from_str::<CacheFile>(&text) {
            Ok(f) if f.v == VERSION => f,
            _ => Self::empty(),
        }
    }

    fn save(&self, file: &CacheFile) {
        let result = (|| -> std::io::Result<()> {
            crate::paths::ensure_parent_dir(&self.path)?;
            let tmp = self.path.with_extension("json.tmp");
            std::fs::write(
                &tmp,
                serde_json::to_vec(file).map_err(std::io::Error::other)?,
            )?;
            std::fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = result {
            log::warn!("AI 复盘缓存写入失败: {e}");
        }
    }

    /// 读一条；命中（非空串）时刷新访问时间
    pub fn read(&self, key: &str, now_ms: u64) -> Option<String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load();
        let entry = file
            .entries
            .iter_mut()
            .find(|e| e.key == key && !e.markdown.is_empty())?;
        entry.t = now_ms;
        let markdown = entry.markdown.clone();
        self.save(&file);
        Some(markdown)
    }

    /// 写一条并淘汰到上限（最近访问最早的先淘汰）
    pub fn write(&self, key: &str, markdown: &str, now_ms: u64) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load();
        file.entries.retain(|e| e.key != key);
        file.entries.push(Entry {
            key: key.to_string(),
            t: now_ms,
            markdown: markdown.to_string(),
        });
        if file.entries.len() > CACHE_LIMIT {
            file.entries
                .sort_by(|a, b| a.t.cmp(&b.t).then_with(|| a.key.cmp(&b.key)));
            let excess = file.entries.len() - CACHE_LIMIT;
            file.entries.drain(..excess);
        }
        self.save(&file);
    }
}

/// 生产缓存：app 数据目录（Windows 为 exe 目录，同 config.yaml）
pub static REVIEW_CACHE: LazyLock<ReviewCache> =
    LazyLock::new(|| ReviewCache::new(crate::paths::data_file(CACHE_FILE)));

/// 当前毫秒时间戳
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache() -> (ReviewCache, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("ai-review-cache-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join(CACHE_FILE);
        (ReviewCache::new(path.clone()), path)
    }

    #[test]
    fn miss_then_roundtrip() {
        let (c, _) = temp_cache();
        assert_eq!(c.read("k", 1), None);
        c.write("k", "md", 2);
        assert_eq!(c.read("k", 3).as_deref(), Some("md"));
    }

    #[test]
    fn overwrite_same_key_keeps_one_entry() {
        let (c, path) = temp_cache();
        c.write("k", "a", 1);
        c.write("k", "b", 2);
        assert_eq!(c.read("k", 3).as_deref(), Some("b"));
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(file["v"], 1);
        assert_eq!(file["entries"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn evicts_least_recently_used_beyond_limit() {
        let (c, _) = temp_cache();
        for i in 0..CACHE_LIMIT as u64 {
            c.write(&format!("k{i}"), "x", 10 + i);
        }
        // 读一次 k0：刷新访问时间，淘汰改落在 k1
        assert!(c.read("k0", 1000).is_some());
        c.write("new", "x", 1001);
        assert!(c.read("k0", 1002).is_some());
        assert!(c.read("k1", 1003).is_none());
        assert!(c.read("new", 1004).is_some());
    }

    #[test]
    fn exactly_limit_entries_after_101_writes() {
        let (c, path) = temp_cache();
        for i in 0..=CACHE_LIMIT as u64 {
            c.write(&format!("k{i}"), "x", i);
        }
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(file["entries"].as_array().unwrap().len(), CACHE_LIMIT);
        assert!(c.read("k0", 999).is_none(), "最旧的被淘汰");
    }

    #[test]
    fn corrupt_file_counts_as_empty_and_is_rewritten() {
        let (c, path) = temp_cache();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(c.read("k", 1), None);
        c.write("k", "md", 2);
        assert_eq!(c.read("k", 3).as_deref(), Some("md"));
        std::fs::write(
            &path,
            r#"{"v":99,"entries":[{"key":"k","t":1,"markdown":"old"}]}"#,
        )
        .unwrap();
        assert_eq!(c.read("k", 4), None, "版本不符当作空");
    }

    #[test]
    fn empty_string_counts_as_miss() {
        let (c, _) = temp_cache();
        c.write("k", "", 1);
        assert_eq!(c.read("k", 2), None);
        c.write("k", "md", 3);
        assert_eq!(c.read("k", 4).as_deref(), Some("md"));
    }

    #[test]
    fn write_is_atomic_and_leaves_no_temp_file() {
        let (c, path) = temp_cache();
        c.write("k", "md", 1);
        let dir = path.parent().unwrap();
        let names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![CACHE_FILE.to_string()]);
    }

    #[test]
    fn concurrent_writes_all_land() {
        let (c, _) = temp_cache();
        let c = std::sync::Arc::new(c);
        let handles: Vec<_> = (0..8u64)
            .map(|i| {
                let c = c.clone();
                std::thread::spawn(move || c.write(&format!("t{i}"), "x", i))
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        for i in 0..8u64 {
            assert!(c.read(&format!("t{i}"), 100).is_some(), "t{i} 丢失");
        }
    }
}
