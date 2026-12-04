//! # 国服大盘基准与阈值（TS `scoring/baseline.ts` / `thresholds.ts` / `normalize.ts` / `data.ts`）
//!
//! - 基准：键 `<queue>|<position>|<championId>`，`*` 为汇总格；查询逐指标回退 英雄格 → 位置格 → 队列格；无分路模式位置恒为 `*`
//! - 阈值：同「队列 × 位置 × 是否有时间线」语料总分 / 分项分的十分位（P10..P90）；回退 q|pos|模式 → q|*|模式 → q|pos|notl → q|*|notl → *|*|模式 → *|*|notl → 默认
//! - z 归一化：z = (value − mean) / max(std, 1e-6)，截断到 [−3, 3]；基准缺失时用本局 10 人的相对统计兜底
//! - 入库数据：`src/data/baseline/{baseline,thresholds}.json`（`scripts/baseline` 构建产物，原位置不动），`include_str!` 后解析一次

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::metrics::Metric;
use super::sub_scores::SubScoreKey;
use crate::match_analysis::js::js_sort_order;
use crate::match_analysis::position::TeamPosition;

/// 单指标统计（总体标准差）
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct MetricStats {
    pub mean: f64,
    pub std: f64,
}

/// 一个格子：样本局数 + 各指标统计（键为 [`Metric::as_str`]）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct CellStats {
    pub n: f64,
    #[serde(default)]
    pub metrics: HashMap<String, MetricStats>,
}

/// 基准库（TS `Baseline`）；`meta` 只做透传，评分不读
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Baseline {
    #[serde(default)]
    pub meta: Value,
    #[serde(default)]
    pub cells: HashMap<String, CellStats>,
}

/// 格子 / 指标的最少样本数（构建脚本用；评分只查不建）
pub const MIN_CELL_SAMPLES: i64 = 50;

/// 队列 → 基准队列（TS `baselineQueue`）：匹配征召 / 自选 / 快速与单双排同形，借用 420；无可用基准的队列为 `None`
pub fn baseline_queue(queue_id: i64) -> Option<i64> {
    match queue_id {
        420 | 400 | 430 | 490 => Some(420),
        440 => Some(440),
        450 => Some(450),
        2400 => Some(2400),
        _ => None,
    }
}

/// 位置键（TS `positionKey`）：无分路或位置未知时为 `*`
pub fn position_key(position: TeamPosition, has_lanes: bool) -> &'static str {
    if !has_lanes {
        return "*";
    }
    match position {
        TeamPosition::Top => "TOP",
        TeamPosition::Jungle => "JUNGLE",
        TeamPosition::Middle => "MIDDLE",
        TeamPosition::Bottom => "BOTTOM",
        TeamPosition::Utility => "UTILITY",
        TeamPosition::Unknown => "*",
    }
}

/// 格子键（TS `cellKey`）；`champion` 为英雄 id 字符串或 `*`
pub fn cell_key(queue: i64, position: &str, champion: &str) -> String {
    format!("{queue}|{position}|{champion}")
}

/// 格子键缓冲长度：基准队列最长 4 位 + `|` + 位置最长 7 字节 + `|` + i64 最长 20 字节 = 33，留余量
const CELL_KEY_BUF: usize = 40;

/// 在栈缓冲里写出格子键（同 [`cell_key`]；`champion` 为 `None` 时写 `*`），返回借用缓冲的 `&str`，不分配
fn write_cell_key<'a>(
    buf: &'a mut [u8; CELL_KEY_BUF],
    queue: i64,
    position: &str,
    champion: Option<i64>,
) -> &'a str {
    use std::io::Write;
    let len = {
        let mut cur = std::io::Cursor::new(&mut buf[..]);
        match champion {
            Some(c) => write!(cur, "{queue}|{position}|{c}"),
            None => write!(cur, "{queue}|{position}|*"),
        }
        .expect("格子键不超过 40 字节");
        cur.position() as usize
    };
    std::str::from_utf8(&buf[..len]).expect("格子键是 ASCII")
}

/// 查某玩家某指标的基准统计（TS `lookupStats`，逐指标回退）；三级都没有时为 `None`（调用方改用本局相对统计）。
///
/// 键在栈上拼、按需回退（上一级命中即返回），不分配；结果与 TS「三键去重后依次查」相同（重复键查两次结果一样）
pub fn lookup_stats(
    b: &Baseline,
    queue_id: i64,
    position: TeamPosition,
    champion_id: i64,
    has_lanes: bool,
    metric: Metric,
) -> Option<MetricStats> {
    let q = baseline_queue(queue_id)?;
    let pos = position_key(position, has_lanes);
    let m = metric.as_str();
    let find = |key: &str| b.cells.get(key).and_then(|c| c.metrics.get(m)).copied();
    let mut buf = [0u8; CELL_KEY_BUF];
    if let Some(s) = find(write_cell_key(&mut buf, q, pos, Some(champion_id))) {
        return Some(s);
    }
    if let Some(s) = find(write_cell_key(&mut buf, q, pos, None)) {
        return Some(s);
    }
    find(write_cell_key(&mut buf, q, "*", None))
}

/// 十分位：下标 0..8 对应 P10..P90（TS `Deciles`）
pub type Deciles = Vec<f64>;

/// 阈值格（TS `ThresholdCell`）；`sub` 的键为 [`SubScoreKey::as_str`]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ThresholdCell {
    pub n: f64,
    pub total: Deciles,
    #[serde(default)]
    pub sub: HashMap<String, Deciles>,
}

impl ThresholdCell {
    /// 某分项的十分位；阈值库里没有该分项时为 `None`
    pub fn sub_deciles(&self, k: SubScoreKey) -> Option<&[f64]> {
        self.sub.get(k.as_str()).map(Vec::as_slice)
    }
}

/// 阈值库（TS `Thresholds`）；`meta` 只做透传
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Thresholds {
    #[serde(default)]
    pub meta: Value,
    #[serde(default)]
    pub cells: HashMap<String, ThresholdCell>,
}

/// 阈值库为空时的兜底（TS `DEFAULT_THRESHOLD`，取自 2 万局终局口径原型的量级）
pub static DEFAULT_THRESHOLD: LazyLock<ThresholdCell> = LazyLock::new(|| ThresholdCell {
    n: 0.0,
    total: vec![-0.8, -0.55, -0.35, -0.15, 0.0, 0.15, 0.3, 0.55, 0.85],
    sub: HashMap::new(),
});

/// 阈值键（TS `thresholdKey`）；`queue` 为 `None` 时写 `*`
pub fn threshold_key(queue: Option<i64>, position: &str, with_timeline: bool) -> String {
    let q = queue.map_or_else(|| "*".to_string(), |q| q.to_string());
    let mode = if with_timeline { "tl" } else { "notl" };
    format!("{q}|{position}|{mode}")
}

/// 按回退顺序查阈值格（TS `lookupThresholds`）；全部落空时返回 [`DEFAULT_THRESHOLD`]
pub fn lookup_thresholds(
    th: &Thresholds,
    queue_id: i64,
    position: TeamPosition,
    has_lanes: bool,
    with_timeline: bool,
) -> &ThresholdCell {
    let pos = position_key(position, has_lanes);
    let mut keys: Vec<String> = match baseline_queue(queue_id) {
        None => Vec::new(),
        Some(q) => vec![
            threshold_key(Some(q), pos, with_timeline),
            threshold_key(Some(q), "*", with_timeline),
            threshold_key(Some(q), pos, false),
            threshold_key(Some(q), "*", false),
        ],
    };
    keys.push(threshold_key(None, "*", with_timeline));
    keys.push(threshold_key(None, "*", false));
    keys.iter()
        .find_map(|k| th.cells.get(k))
        .unwrap_or(&*DEFAULT_THRESHOLD)
}

/// 取第 p 百分位（TS `decileAt`，p ∈ 10..90）；十分位不足 9 个时 TS 得 `undefined`，比较恒为假，这里返回 NaN 复刻
pub fn decile_at(d: &[f64], p: u32) -> f64 {
    d.get((p / 10) as usize - 1).copied().unwrap_or(f64::NAN)
}

/// 分档文字（TS `percentileBand`）：如 `P60~P70`、`低于 P10`、`高于 P90`
pub fn percentile_band(value: f64, d: &[f64]) -> String {
    let k = d.iter().filter(|x| **x <= value).count();
    if k == 0 {
        return "低于 P10".to_string();
    }
    if k >= 9 {
        return "高于 P90".to_string();
    }
    format!("P{}~P{}", k * 10, k * 10 + 10)
}

/// 已升序数组的线性插值分位数（TS `percentile`，q ∈ [0,1]）；空数组为 NaN
pub fn percentile(sorted_asc: &[f64], q: f64) -> f64 {
    if sorted_asc.is_empty() {
        return f64::NAN;
    }
    let idx = q * (sorted_asc.len() - 1) as f64;
    let lo = idx.floor();
    let hi = idx.ceil();
    let (a, b) = (sorted_asc[lo as usize], sorted_asc[hi as usize]);
    a + (b - a) * (idx - lo)
}

/// 十分位 P10..P90（TS `deciles`）
pub fn deciles(values: &[f64]) -> Deciles {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| js_sort_order(a - b));
    (1..=9)
        .map(|i| percentile(&sorted, f64::from(i) / 10.0))
        .collect()
}

/// z 截断（TS `Z_CLAMP`）
pub const Z_CLAMP: f64 = 3.0;
/// 标准差下限（TS `STD_FLOOR`）
pub const STD_FLOOR: f64 = 1e-6;

/// z 归一化（TS `zScore`）；value 缺失 / 非有限、或 stats 缺失时为 `None`
pub fn z_score(value: Option<f64>, stats: Option<MetricStats>) -> Option<f64> {
    let (Some(v), Some(s)) = (value, stats) else {
        return None;
    };
    if !v.is_finite() {
        return None;
    }
    let z = (v - s.mean) / s.std.max(STD_FLOOR);
    // TS `Math.max(-3, Math.min(3, z))`；基准 mean / std 恒为有限数，z 不会是 NaN
    Some(z.clamp(-Z_CLAMP, Z_CLAMP))
}

/// 本局相对统计（TS `localStats`，总体标准差）；有效值少于 2 个时为 `None`
pub fn local_stats(values: &[Option<f64>]) -> Option<MetricStats> {
    let v: Vec<f64> = values
        .iter()
        .flatten()
        .copied()
        .filter(|x| x.is_finite())
        .collect();
    if v.len() < 2 {
        return None;
    }
    let n = v.len() as f64;
    let mean = v.iter().fold(0.0, |s, x| s + x) / n;
    let variance = v.iter().fold(0.0, |s, x| s + (x - mean).powi(2)) / n;
    Some(MetricStats {
        mean,
        std: variance.sqrt(),
    })
}

/// 打分数据（TS `ScoringData`）；`Default` 为空基准 + 空阈值（TS `EMPTY_SCORING_DATA`：全部走本局相对统计与默认阈值）
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScoringData {
    pub baseline: Baseline,
    pub thresholds: Thresholds,
}

const BASELINE_JSON: &str = include_str!("../../../../src/data/baseline/baseline.json");
const THRESHOLDS_JSON: &str = include_str!("../../../../src/data/baseline/thresholds.json");

/// 入库基准 + 阈值（TS `DEFAULT_SCORING_DATA`）；JSON 由构建脚本保证形状，解析失败即构建产物损坏
pub static DEFAULT_SCORING_DATA: LazyLock<ScoringData> = LazyLock::new(|| ScoringData {
    baseline: serde_json::from_str(BASELINE_JSON).expect("入库 baseline.json 可解析"),
    thresholds: serde_json::from_str(THRESHOLDS_JSON).expect("入库 thresholds.json 可解析"),
});

impl ScoringData {
    /// 从目录读 `baseline.json` + `thresholds.json`（examples 的 `--data-dir` / `--scoring-data`：非入库或未编译进来的基准）
    pub fn from_dir(dir: &std::path::Path) -> Result<ScoringData, String> {
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .map_err(|e| format!("读 {} 失败: {e}", dir.join(name).display()))
        };
        Ok(ScoringData {
            baseline: serde_json::from_str(&read("baseline.json")?)
                .map_err(|e| format!("解析 baseline.json 失败: {e}"))?,
            thresholds: serde_json::from_str(&read("thresholds.json")?)
                .map_err(|e| format!("解析 thresholds.json 失败: {e}"))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::position::TeamPosition;
    use crate::match_analysis::scoring::metrics::{Metric, END_METRICS, TIMELINE_METRICS};
    use crate::match_analysis::scoring::test_helpers::assert_close;

    fn stats(mean: f64, std: f64) -> MetricStats {
        MetricStats { mean, std }
    }

    fn cell(n: f64, metrics: &[(&str, MetricStats)]) -> CellStats {
        CellStats {
            n,
            metrics: metrics.iter().map(|(k, s)| (k.to_string(), *s)).collect(),
        }
    }

    /// TS 用例的基准 `B`
    fn b() -> Baseline {
        Baseline {
            meta: Value::Null,
            cells: [
                ("420|TOP|86", cell(60.0, &[("gpm", stats(400.0, 50.0))])),
                (
                    "420|TOP|*",
                    cell(
                        500.0,
                        &[("gpm", stats(410.0, 60.0)), ("csm", stats(7.0, 1.0))],
                    ),
                ),
                ("420|*|*", cell(2000.0, &[("dpm", stats(700.0, 200.0))])),
                ("450|*|*", cell(900.0, &[("gpm", stats(900.0, 100.0))])),
            ]
            .into_iter()
            .map(|(k, c)| (k.to_string(), c))
            .collect(),
        }
    }

    // ═════ baseline lookup ═════
    #[test]
    fn should_fall_back_champion_then_position_then_queue_per_metric() {
        let b = b();
        let top = TeamPosition::Top;
        assert_eq!(
            lookup_stats(&b, 420, top, 86, true, Metric::Gpm),
            Some(stats(400.0, 50.0))
        );
        assert_eq!(
            lookup_stats(&b, 420, top, 86, true, Metric::Csm),
            Some(stats(7.0, 1.0))
        );
        assert_eq!(
            lookup_stats(&b, 420, top, 86, true, Metric::Dpm),
            Some(stats(700.0, 200.0))
        );
        assert_eq!(lookup_stats(&b, 420, top, 86, true, Metric::Kda), None);
    }

    #[test]
    fn should_ignore_position_without_lanes_alias_queues_and_reject_unknown_queue() {
        let b = b();
        let top = TeamPosition::Top;
        assert_eq!(
            lookup_stats(&b, 450, top, 86, false, Metric::Gpm),
            Some(stats(900.0, 100.0))
        );
        assert_eq!(
            lookup_stats(&b, 430, top, 86, true, Metric::Gpm),
            Some(stats(400.0, 50.0))
        );
        assert_eq!(lookup_stats(&b, 1700, top, 86, true, Metric::Gpm), None);
        assert_eq!(baseline_queue(440), Some(440));
        assert_eq!(position_key(TeamPosition::Unknown, true), "*");
        assert_eq!(position_key(TeamPosition::Top, false), "*");
        assert_eq!(cell_key(420, "TOP", "*"), "420|TOP|*");
    }

    // ═════ zScore / localStats ═════
    #[test]
    fn should_clamp_z_to_three_and_floor_std() {
        assert_close(
            z_score(Some(900.0), Some(stats(1000.0, 100.0))).unwrap(),
            -1.0,
            2,
        );
        assert_eq!(z_score(Some(1500.0), Some(stats(1000.0, 100.0))), Some(3.0));
        assert_eq!(z_score(Some(700.0), Some(stats(1000.0, 100.0))), Some(-3.0));
        assert_eq!(z_score(Some(1000.0), Some(stats(1000.0, 0.0))), Some(0.0));
        assert_eq!(z_score(Some(1001.0), Some(stats(1000.0, 0.0))), Some(3.0));
        assert_eq!(z_score(None, Some(stats(0.0, 1.0))), None);
        assert_eq!(z_score(Some(1.0), None), None);
    }

    #[test]
    fn should_need_two_valid_values_for_local_stats() {
        let s = local_stats(&[Some(1.0), Some(2.0), Some(3.0), None]).unwrap();
        assert_close(s.mean, 2.0, 2);
        assert_close(s.std, 0.8165, 4);
        assert_eq!(local_stats(&[Some(5.0), None]), None);
    }

    // ═════ percentiles ═════
    #[test]
    fn should_interpolate_percentiles_linearly() {
        let v = [1.0, 2.0, 3.0, 4.0, 5.0];
        assert_close(percentile(&v, 0.1), 1.4, 2);
        assert_eq!(percentile(&v, 0.5), 3.0);
        assert_close(percentile(&v, 0.8), 4.2, 2);
        assert_eq!(percentile(&[7.0], 0.3), 7.0);
    }

    #[test]
    fn should_compute_deciles_and_bands() {
        let d = deciles(&[10.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        assert_eq!(d, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        assert_eq!(percentile_band(0.5, &d), "低于 P10");
        assert_eq!(percentile_band(1.0, &d), "P10~P20");
        assert_eq!(percentile_band(5.5, &d), "P50~P60");
        assert_eq!(percentile_band(9.0, &d), "高于 P90");
    }

    // ═════ lookupThresholds ═════
    #[test]
    fn should_fall_back_threshold_cells_in_order() {
        let cell = |n: f64| ThresholdCell {
            n,
            total: vec![n; 9],
            sub: HashMap::new(),
        };
        let th = Thresholds {
            meta: Value::Null,
            cells: [
                ("420|TOP|tl", cell(1.0)),
                ("420|*|notl", cell(2.0)),
                ("*|*|tl", cell(3.0)),
            ]
            .into_iter()
            .map(|(k, c)| (k.to_string(), c))
            .collect(),
        };
        let top = TeamPosition::Top;
        assert_eq!(lookup_thresholds(&th, 420, top, true, true).n, 1.0);
        assert_eq!(
            lookup_thresholds(&th, 420, TeamPosition::Jungle, true, true).n,
            2.0
        );
        assert_eq!(lookup_thresholds(&th, 430, top, true, true).n, 1.0);
        assert_eq!(lookup_thresholds(&th, 9999, top, true, true).n, 3.0);
        assert!(std::ptr::eq(
            lookup_thresholds(&th, 9999, top, true, false),
            &*DEFAULT_THRESHOLD
        ));
    }

    // ═════ Rust 新增 ═════
    #[test]
    fn should_parse_committed_baseline_and_thresholds() {
        let data = &*DEFAULT_SCORING_DATA;
        assert!(data.baseline.cells.len() > 100);
        assert!(data.thresholds.cells.contains_key("420|TOP|notl"));
        for (key, c) in &data.thresholds.cells {
            assert_eq!(c.total.len(), 9, "{key} 的 total 不是十分位");
        }
        assert_eq!(ScoringData::default().baseline.cells.len(), 0);
    }

    /// 改造前的实现（每次拼 3 个 String），作等价性参照
    fn lookup_stats_reference(
        b: &Baseline,
        queue_id: i64,
        position: TeamPosition,
        champion_id: i64,
        has_lanes: bool,
        metric: Metric,
    ) -> Option<MetricStats> {
        let q = baseline_queue(queue_id)?;
        let pos = position_key(position, has_lanes);
        let keys = [
            cell_key(q, pos, &champion_id.to_string()),
            cell_key(q, pos, "*"),
            cell_key(q, "*", "*"),
        ];
        keys.iter().find_map(|k| {
            b.cells
                .get(k)
                .and_then(|c| c.metrics.get(metric.as_str()))
                .copied()
        })
    }

    #[test]
    fn should_write_cell_keys_identical_to_cell_key() {
        let mut buf = [0u8; CELL_KEY_BUF];
        for q in [420, 440, 450, 2400] {
            for pos in ["TOP", "JUNGLE", "MIDDLE", "BOTTOM", "UTILITY", "*"] {
                for c in [0, 1, 86, 99_999, -1, i64::MAX, i64::MIN] {
                    let want = cell_key(q, pos, &c.to_string());
                    assert_eq!(write_cell_key(&mut buf, q, pos, Some(c)), want);
                }
                assert_eq!(
                    write_cell_key(&mut buf, q, pos, None),
                    cell_key(q, pos, "*")
                );
            }
        }
    }

    #[test]
    fn should_lookup_stats_identically_to_string_key_reference() {
        use std::collections::BTreeSet;
        let positions = [
            TeamPosition::Top,
            TeamPosition::Jungle,
            TeamPosition::Middle,
            TeamPosition::Bottom,
            TeamPosition::Utility,
            TeamPosition::Unknown,
        ];
        let metrics: Vec<Metric> = END_METRICS
            .iter()
            .chain(TIMELINE_METRICS.iter())
            .copied()
            .collect();
        let committed = DEFAULT_SCORING_DATA.baseline.clone();
        let mut champs: BTreeSet<i64> = committed
            .cells
            .keys()
            .filter_map(|k| k.rsplit('|').next()?.parse().ok())
            .collect();
        champs.extend([0, -1, 86, i64::MAX, i64::MIN]);
        let mut checked = 0usize;
        for data in [b(), committed] {
            for q in [420, 440, 450, 2400, 400, 430, 490, 1700, 0, -1] {
                for pos in positions {
                    for lanes in [true, false] {
                        for &c in &champs {
                            for &m in &metrics {
                                assert_eq!(
                                    lookup_stats(&data, q, pos, c, lanes, m),
                                    lookup_stats_reference(&data, q, pos, c, lanes, m),
                                    "q={q} pos={pos:?} champ={c} lanes={lanes} metric={}",
                                    m.as_str()
                                );
                                checked += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(checked > 100_000, "只比了 {checked} 次");
    }

    #[test]
    fn should_load_scoring_data_from_dir_like_compiled_in_data() {
        let d = ScoringData::from_dir(std::path::Path::new("../src/data/baseline")).unwrap();
        assert_eq!(d, *DEFAULT_SCORING_DATA);
        let err = ScoringData::from_dir(std::path::Path::new("../no/such/dir")).unwrap_err();
        assert!(err.contains("baseline.json"), "{err}");
    }

    #[test]
    fn should_fail_from_dir_on_invalid_json_or_missing_thresholds() {
        let dir = std::env::temp_dir().join(format!("sd-from-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("baseline.json"), "{ not json").unwrap();
        let bad = ScoringData::from_dir(&dir).unwrap_err();
        std::fs::copy(
            "../src/data/baseline/baseline.json",
            dir.join("baseline.json"),
        )
        .unwrap();
        let missing = ScoringData::from_dir(&dir).unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(bad.contains("解析 baseline.json"), "{bad}");
        assert!(missing.contains("thresholds.json"), "{missing}");
    }
}
