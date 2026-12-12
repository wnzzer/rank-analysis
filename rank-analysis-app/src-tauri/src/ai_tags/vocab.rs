//! # 词库抽样与反重复（TS `vocab/sampler.ts` + `vocab/deduplicator.ts`）
//!
//! 抽样：跨类别平均分配名额 → 每类洗牌取前 quota → 合并后再洗一次；mulberry32 可重放，
//! 生产种子随机（`io::random_seed`），对拍固定种子（计划决定 16）。
//! 反重复：按 puuid 保留最近 [`MAX_BATCHES`] 批用过的名字（进程内存，生命周期同原 sessionStorage）。

use std::collections::{HashMap, VecDeque};

use crate::match_analysis::js::Mulberry32;

pub use super::vocab_words::{BAD_VOCAB, GOOD_VOCAB};

/// 反重复保留的批数（同 TS `MAX_BATCHES`）
pub const MAX_BATCHES: usize = 3;

/// Fisher–Yates（TS `shuffleInPlace`，`j = floor(rng * (i + 1))`）
fn shuffle<T>(arr: &mut [T], rng: &mut Mulberry32) {
    for i in (1..arr.len()).rev() {
        let j = (rng.next_f64() * (i + 1) as f64).floor() as usize;
        arr.swap(i, j);
    }
}

/// 抽样（TS `sampleVocab`）
///
/// # 参数
/// - `count`: 目标词数；`None` 时由同一个 rng 先抽一个 30–50（TS `options.count ?? 30 + floor(rng() * 21)`）
/// - `seed`: mulberry32 种子
pub fn sample_vocab(vocab: &[(&str, &[&str])], count: Option<usize>, seed: u32) -> Vec<String> {
    let mut rng = Mulberry32::new(seed);
    let requested = count.unwrap_or_else(|| 30 + (rng.next_f64() * 21.0).floor() as usize);
    let total: usize = vocab.iter().map(|(_, words)| words.len()).sum();
    let target = requested.min(total);
    if vocab.is_empty() {
        return vec![];
    }
    let base = target / vocab.len();
    let remainder = target - base * vocab.len();
    let mut picked: Vec<String> = Vec::new();
    for (idx, (_, words)) in vocab.iter().enumerate() {
        let quota = base + usize::from(idx < remainder);
        let mut pool: Vec<&str> = words.to_vec();
        shuffle(&mut pool, &mut rng);
        picked.extend(pool.iter().take(quota).map(|w| (*w).to_string()));
    }
    // 最后再洗一次，免得模型看到按类别成团
    shuffle(&mut picked, &mut rng);
    picked
}

/// 按 puuid 分区的「近期用过的名字」（TS deduplicator）
#[derive(Debug, Default, Clone)]
pub struct RecentNames {
    batches: HashMap<String, VecDeque<Vec<String>>>,
}

impl RecentNames {
    /// 该 puuid 最近几批名字拼平（TS `readRecentNames`）
    pub fn read(&self, puuid: &str) -> Vec<String> {
        self.batches
            .get(puuid)
            .map(|b| b.iter().flatten().cloned().collect())
            .unwrap_or_default()
    }

    /// 该 puuid 的批次原样（对拍比较 sessionStorage 内容用）
    pub fn batches(&self, puuid: &str) -> Vec<Vec<String>> {
        self.batches
            .get(puuid)
            .map(|b| b.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// 追加一批（空批也算一批，同 TS），超过 [`MAX_BATCHES`] 丢最旧的
    pub fn write(&mut self, puuid: &str, names: Vec<String>) {
        let b = self.batches.entry(puuid.to_string()).or_default();
        b.push_back(names);
        while b.len() > MAX_BATCHES {
            b.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const PERMANENT_BANNED: [&str; 4] = ["送葬人", "carry王", "演员王", "送人头"];

    fn categories(v: &[(&str, &[&str])]) -> Vec<String> {
        let mut c: Vec<String> = v.iter().map(|(k, _)| k.to_string()).collect();
        c.sort();
        c
    }

    fn check_vocab_basics(v: &[(&str, &[&str])]) {
        for (cat, words) in v {
            assert!(words.len() >= 15, "{cat} 少于 15 个");
            let set: HashSet<&&str> = words.iter().collect();
            assert_eq!(set.len(), words.len(), "{cat} 有重复");
            for w in *words {
                let len = w.chars().count();
                assert!((2..=7).contains(&len), "{cat} {w} 长度 {len}");
                for b in PERMANENT_BANNED {
                    assert!(!w.contains(b), "{cat} {w} 含禁用词 {b}");
                }
            }
        }
    }

    fn count(v: &[(&str, &[&str])], cat: &str, word: &str) -> bool {
        v.iter().any(|(c, ws)| *c == cat && ws.contains(&word))
    }

    // ---- TS good.spec / bad.spec（各 6 条：类别、数量、禁用词、长度、类内去重、样例） ----

    #[test]
    fn good_vocab_has_five_categories() {
        assert_eq!(
            categories(GOOD_VOCAB),
            vec!["acerbic", "carry", "classical", "meta", "resilient"]
        );
    }

    #[test]
    fn good_vocab_basics() {
        check_vocab_basics(GOOD_VOCAB);
    }

    #[test]
    fn good_vocab_exemplars() {
        assert!(count(GOOD_VOCAB, "acerbic", "严谨逆风千里"));
        assert!(count(GOOD_VOCAB, "carry", "屠夫"));
        assert!(count(GOOD_VOCAB, "resilient", "铁布衫"));
        assert!(count(GOOD_VOCAB, "classical", "逆风千里"));
        assert!(count(GOOD_VOCAB, "meta", "微操王者"));
    }

    #[test]
    fn bad_vocab_has_five_categories() {
        assert_eq!(
            categories(BAD_VOCAB),
            vec!["acerbic", "classical", "floppy", "meta", "theatrical"]
        );
    }

    #[test]
    fn bad_vocab_basics() {
        check_vocab_basics(BAD_VOCAB);
    }

    #[test]
    fn bad_vocab_exemplars() {
        assert!(count(BAD_VOCAB, "acerbic", "咸鱼"));
        assert!(count(BAD_VOCAB, "floppy", "翻车王"));
        assert!(count(BAD_VOCAB, "theatrical", "演技派"));
        assert!(count(BAD_VOCAB, "classical", "暮气沉沉"));
        assert!(count(BAD_VOCAB, "meta", "死亡音乐"));
    }

    #[test]
    fn category_order_follows_ts_object_keys() {
        let good: Vec<&str> = GOOD_VOCAB.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            good,
            vec!["acerbic", "carry", "resilient", "classical", "meta"]
        );
        let bad: Vec<&str> = BAD_VOCAB.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            bad,
            vec!["acerbic", "floppy", "theatrical", "classical", "meta"]
        );
    }

    // ---- TS sampler.spec ----

    #[test]
    fn default_count_is_30_to_50() {
        for seed in 0..200 {
            let n = sample_vocab(GOOD_VOCAB, None, seed).len();
            assert!((30..=50).contains(&n), "seed {seed}: {n}");
        }
    }

    #[test]
    fn exact_count_when_given() {
        assert_eq!(sample_vocab(GOOD_VOCAB, Some(25), 9).len(), 25);
    }

    #[test]
    fn words_come_from_source() {
        let all: HashSet<&str> = GOOD_VOCAB
            .iter()
            .flat_map(|(_, w)| w.iter().copied())
            .collect();
        for w in sample_vocab(GOOD_VOCAB, Some(30), 3) {
            assert!(all.contains(w.as_str()), "{w}");
        }
    }

    #[test]
    fn no_duplicates_in_sample() {
        let out = sample_vocab(GOOD_VOCAB, Some(40), 5);
        assert_eq!(out.iter().collect::<HashSet<_>>().len(), out.len());
    }

    #[test]
    fn different_seeds_differ() {
        assert_ne!(
            sample_vocab(GOOD_VOCAB, Some(30), 1),
            sample_vocab(GOOD_VOCAB, Some(30), 2)
        );
    }

    #[test]
    fn same_seed_is_deterministic() {
        assert_eq!(
            sample_vocab(GOOD_VOCAB, Some(30), 42),
            sample_vocab(GOOD_VOCAB, Some(30), 42)
        );
    }

    #[test]
    fn every_category_in_40_word_sample() {
        let out: HashSet<String> = sample_vocab(GOOD_VOCAB, Some(40), 7).into_iter().collect();
        for (cat, words) in GOOD_VOCAB {
            assert!(words.iter().any(|w| out.contains(*w)), "{cat} 没抽到");
        }
    }

    #[test]
    fn works_with_bad_vocab() {
        assert_eq!(sample_vocab(BAD_VOCAB, Some(30), 11).len(), 30);
    }

    #[test]
    fn count_is_clamped_to_corpus() {
        let tiny: &[(&str, &[&str])] = &[("only", &["a", "b", "c"])];
        assert_eq!(sample_vocab(tiny, Some(100), 1).len(), 3);
        assert!(sample_vocab(&[], Some(10), 1).is_empty());
    }

    // ---- TS deduplicator.spec（clear 两条随 clearRecentNames 删除；sessionStorage 损坏一条无对应物） ----

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn round_trips_a_batch() {
        let mut r = RecentNames::default();
        r.write("p1", names(&["雕花匠", "收割者", "夜枭"]));
        assert_eq!(r.read("p1"), names(&["雕花匠", "收割者", "夜枭"]));
    }

    #[test]
    fn appends_batches_in_order() {
        let mut r = RecentNames::default();
        r.write("p1", names(&["A1", "A2"]));
        r.write("p1", names(&["B1", "B2"]));
        r.write("p1", names(&["C1", "C2"]));
        assert_eq!(r.read("p1"), names(&["A1", "A2", "B1", "B2", "C1", "C2"]));
    }

    #[test]
    fn keeps_only_latest_three_batches() {
        assert_eq!(MAX_BATCHES, 3);
        let mut r = RecentNames::default();
        for b in ["A1", "B1", "C1", "D1"] {
            r.write("p1", names(&[b]));
        }
        assert_eq!(r.read("p1"), names(&["B1", "C1", "D1"]));
        assert_eq!(
            r.batches("p1"),
            vec![names(&["B1"]), names(&["C1"]), names(&["D1"])]
        );
    }

    #[test]
    fn isolates_puuids() {
        let mut r = RecentNames::default();
        r.write("p1", names(&["X"]));
        r.write("p2", names(&["Y"]));
        assert_eq!(r.read("p1"), names(&["X"]));
        assert_eq!(r.read("p2"), names(&["Y"]));
    }

    #[test]
    fn empty_write_reads_empty_but_counts_as_batch() {
        let mut r = RecentNames::default();
        r.write("p1", vec![]);
        assert!(r.read("p1").is_empty());
        assert_eq!(r.batches("p1"), vec![Vec::<String>::new()]);
    }

    #[test]
    fn unknown_puuid_reads_empty() {
        assert!(RecentNames::default().read("ghost").is_empty());
    }
}
