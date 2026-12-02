//! # R₀ 对拍比较器（规格「两阶段验收 / R₀」）与 R₀ → R₁ 均值变化报告
//!
//! [`compare_json`]：逐键比较两份 JSON，数值容差 [`PARITY_TOL`]（两侧都是整数时必须逐值相等），键集合、数组长度、
//! 字符串、布尔必须完全一致；`ignore` 里的 JSON 指针（如 `/meta/builtAt`）整棵跳过。容差写死，不做成参数

use serde_json::Value;

use crate::match_analysis::scoring::baseline::{Baseline, STD_FLOOR};

/// R₀ 数值容差（规格「数值容差 1e-9」）
pub const PARITY_TOL: f64 = 1e-9;

/// 一次比较的结果：差异描述 + 每个 `ignore` 指针跳过的叶子数（与 `ignore` 同序；未命中为 `None`）
#[derive(Debug, Default, PartialEq)]
pub struct CompareReport {
    pub diffs: Vec<String>,
    pub skipped: Vec<Option<usize>>,
}

/// 逐键比较；返回差异描述（JSON 指针 + 期望 / 实际），为空即一致。
/// `ignore` 指针必须以 `/` 开头（空串即根，不是可忽略路径）且必须命中某个节点，否则各计一条差异
pub fn compare_json(expected: &Value, actual: &Value, ignore: &[&str]) -> Vec<String> {
    compare_json_report(expected, actual, ignore).diffs
}

/// 同 [`compare_json`]，另给出每个 `ignore` 指针跳过的叶子数
pub fn compare_json_report(expected: &Value, actual: &Value, ignore: &[&str]) -> CompareReport {
    let mut w = Walker {
        ignore,
        skipped: vec![None; ignore.len()],
        out: Vec::new(),
    };
    w.walk("", expected, actual);
    for (p, hit) in ignore.iter().zip(&w.skipped) {
        if !p.starts_with('/') {
            w.out.push(format!("非法 ignore 指针 {p:?}：必须以 / 开头"));
        } else if hit.is_none() {
            w.out.push(format!("ignore 指针 {p} 未命中任何节点"));
        }
    }
    CompareReport {
        diffs: w.out,
        skipped: w.skipped,
    }
}

/// 值里的叶子（非对象、非数组）个数
fn leaves(v: &Value) -> usize {
    match v {
        Value::Object(m) => m.values().map(leaves).sum(),
        Value::Array(a) => a.iter().map(leaves).sum(),
        _ => 1,
    }
}

struct Walker<'a> {
    ignore: &'a [&'a str],
    skipped: Vec<Option<usize>>,
    out: Vec<String>,
}

impl Walker<'_> {
    /// `path` 被某个合法 ignore 指针命中则记账（跳过的叶子数取期望侧，没有则取实际侧）并返回 `true`；根（空路径）永不可忽略
    fn ignored(&mut self, path: &str, e: Option<&Value>, a: Option<&Value>) -> bool {
        if path.is_empty() {
            return false;
        }
        let mut hit = false;
        for (i, p) in self.ignore.iter().enumerate() {
            if *p == path {
                let n = e.or(a).map_or(0, leaves);
                *self.skipped[i].get_or_insert(0) += n;
                hit = true;
            }
        }
        hit
    }

    fn walk(&mut self, path: &str, e: &Value, a: &Value) {
        if self.ignored(path, Some(e), Some(a)) {
            return;
        }
        match (e, a) {
            (Value::Object(me), Value::Object(ma)) => {
                for (k, ve) in me {
                    let p = format!("{path}/{k}");
                    match ma.get(k) {
                        Some(va) => self.walk(&p, ve, va),
                        None if !self.ignored(&p, Some(ve), None) => {
                            self.out.push(format!("{p}：实际缺少"));
                        }
                        None => {}
                    }
                }
                for (k, va) in ma.iter().filter(|(k, _)| !me.contains_key(*k)) {
                    let p = format!("{path}/{k}");
                    if !self.ignored(&p, None, Some(va)) {
                        self.out.push(format!("{p}：实际多出"));
                    }
                }
            }
            (Value::Array(ae), Value::Array(aa)) => {
                if ae.len() != aa.len() {
                    self.out
                        .push(format!("{path}：数组长度 {} ≠ {}", ae.len(), aa.len()));
                    return;
                }
                for (i, (x, y)) in ae.iter().zip(aa).enumerate() {
                    self.walk(&format!("{path}/{i}"), x, y);
                }
            }
            (Value::Number(x), Value::Number(y)) => {
                let same = match (x.as_i64(), y.as_i64()) {
                    (Some(i), Some(j)) => i == j,
                    _ => {
                        let (fx, fy) = (
                            x.as_f64().unwrap_or(f64::NAN),
                            y.as_f64().unwrap_or(f64::NAN),
                        );
                        (fx - fy).abs() <= PARITY_TOL
                    }
                };
                if !same {
                    self.out.push(format!("{path}：期望 {x} 实际 {y}"));
                }
            }
            _ => {
                if e != a {
                    self.out.push(format!("{path}：期望 {e} 实际 {a}"));
                }
            }
        }
    }
}

/// 一格的均值变化（报告用）
#[derive(Debug, Clone, PartialEq)]
pub struct MeanChange {
    pub cell: String,
    pub metric: String,
    pub before: f64,
    pub after: f64,
    /// |Δ均值| / max(R₀ 标准差, 1e-6)
    pub shift_in_std: f64,
}

/// R₀ → R₁ 每格均值变化最大的 `n` 格（规格 R₁ 报告第 3 项，不设门槛）：两边都有的格子里，各取变化最大的指标
/// （以 R₀ 标准差为单位，不同指标可比），再按变化从大到小排；并列按格子键、指标名定序
pub fn top_mean_changes(r0: &Baseline, r1: &Baseline, n: usize) -> Vec<MeanChange> {
    let mut out: Vec<MeanChange> = r0
        .cells
        .iter()
        .filter_map(|(cell, c0)| {
            let c1 = r1.cells.get(cell)?;
            c0.metrics
                .iter()
                .filter_map(|(m, s0)| {
                    let s1 = c1.metrics.get(m)?;
                    Some(MeanChange {
                        cell: cell.clone(),
                        metric: m.clone(),
                        before: s0.mean,
                        after: s1.mean,
                        shift_in_std: (s1.mean - s0.mean).abs() / s0.std.max(STD_FLOOR),
                    })
                })
                .max_by(|a, b| {
                    a.shift_in_std
                        .total_cmp(&b.shift_in_std)
                        .then_with(|| b.metric.cmp(&a.metric))
                })
        })
        .collect();
    out.sort_by(|a, b| {
        b.shift_in_std
            .total_cmp(&a.shift_in_std)
            .then_with(|| a.cell.cmp(&b.cell))
    });
    out.truncate(n);
    out
}

/// (只在 R₀ 的格子数, 只在 R₁ 的格子数)
pub fn cell_set_changes(r0: &Baseline, r1: &Baseline) -> (usize, usize) {
    (
        r0.cells
            .keys()
            .filter(|k| !r1.cells.contains_key(*k))
            .count(),
        r1.cells
            .keys()
            .filter(|k| !r0.cells.contains_key(*k))
            .count(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::scoring::baseline::{CellStats, MetricStats};
    use serde_json::json;

    #[test]
    fn should_accept_float_noise_within_tolerance_only() {
        assert!(compare_json(&json!({ "a": 1.0 }), &json!({ "a": 1.0 + 5e-10 }), &[]).is_empty());
        assert_eq!(
            compare_json(&json!({ "a": 1.0 }), &json!({ "a": 1.0 + 2e-9 }), &[]).len(),
            1
        );
        assert!(compare_json(&json!({ "n": 3 }), &json!({ "n": 3.0 }), &[]).is_empty());
    }

    #[test]
    fn should_require_exact_integers_keys_arrays_and_types() {
        assert_eq!(
            compare_json(&json!({ "n": 3 }), &json!({ "n": 4 }), &[]).len(),
            1
        );
        let d = compare_json(&json!({ "a": 1, "b": 2 }), &json!({ "a": 1, "c": 2 }), &[]);
        assert_eq!(d.len(), 2);
        assert!(d.iter().any(|x| x.starts_with("/b")) && d.iter().any(|x| x.starts_with("/c")));
        assert_eq!(compare_json(&json!([1, 2]), &json!([1]), &[]).len(), 1);
        assert_eq!(
            compare_json(&json!({ "a": "1" }), &json!({ "a": 1 }), &[]).len(),
            1
        );
        assert_eq!(
            compare_json(&json!({ "v": ["16.1"] }), &json!({ "v": ["16.2"] }), &[]).len(),
            1
        );
    }

    #[test]
    fn should_never_treat_empty_or_unmatched_ignore_as_skip() {
        let a = json!({ "x": 1, "meta": { "builtAt": "x" } });
        let b = json!({ "x": 2, "meta": { "builtAt": "y" } });
        let d = compare_json(&a, &b, &[""]);
        assert!(d.iter().any(|x| x.contains("/x")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("非法")), "{d:?}");
        assert!(compare_json(&a, &a, &["meta/builtAt"])
            .iter()
            .any(|x| x.contains("非法")));
        let d = compare_json(&a, &a, &["/meta/builtat"]);
        assert_eq!(d.len(), 1);
        assert!(d[0].contains("/meta/builtat"), "{d:?}");
        let r = compare_json_report(&a, &b, &["/meta/builtAt", "/x"]);
        assert_eq!(r.skipped, vec![Some(1), Some(1)]);
        let r = compare_json_report(
            &json!({ "m": { "a": 1, "b": [1, 2] } }),
            &json!({}),
            &["/m"],
        );
        assert!(r.diffs.is_empty());
        assert_eq!(r.skipped, vec![Some(3)]);
    }

    #[test]
    fn should_use_absolute_tolerance_and_exact_large_integers_and_null() {
        assert_eq!(
            compare_json(&json!({ "a": 1e6 }), &json!({ "a": 1e6 + 1e-8 }), &[]).len(),
            1
        );
        let big = 9_007_199_254_740_000_i64;
        assert_eq!(
            compare_json(&json!({ "a": big }), &json!({ "a": big + 1 }), &[]).len(),
            1
        );
        assert_eq!(
            compare_json(&json!({ "a": null }), &json!({ "a": 0 }), &[]).len(),
            1
        );
    }

    #[test]
    fn should_skip_ignored_pointer_only() {
        let a = json!({ "meta": { "builtAt": "x", "sampleGames": 1 } });
        let b = json!({ "meta": { "builtAt": "y", "sampleGames": 1 } });
        assert!(compare_json(&a, &b, &["/meta/builtAt"]).is_empty());
        assert_eq!(compare_json(&a, &b, &[]).len(), 1);
        let c = json!({ "meta": { "builtAt": "y", "sampleGames": 2 } });
        assert_eq!(compare_json(&a, &c, &["/meta/builtAt"]).len(), 1);
    }

    type MetricRow<'a> = (&'a str, f64, f64);

    fn base(cells: &[(&str, &[MetricRow])]) -> Baseline {
        Baseline {
            meta: Value::Null,
            cells: cells
                .iter()
                .map(|(k, ms)| {
                    (
                        k.to_string(),
                        CellStats {
                            n: 100.0,
                            metrics: ms
                                .iter()
                                .map(|(m, mean, std)| {
                                    (
                                        m.to_string(),
                                        MetricStats {
                                            mean: *mean,
                                            std: *std,
                                        },
                                    )
                                })
                                .collect(),
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn should_rank_cells_by_largest_mean_shift_in_r0_std_units() {
        let r0 = base(&[
            ("420|TOP|1", &[("gpm", 400.0, 50.0), ("dpm", 800.0, 100.0)]),
            ("420|TOP|2", &[("gpm", 400.0, 10.0)]),
            ("420|TOP|3", &[("gpm", 400.0, 50.0)]),
            ("420|TOP|9", &[("gpm", 1.0, 1.0)]),
        ]);
        let r1 = base(&[
            ("420|TOP|1", &[("gpm", 410.0, 50.0), ("dpm", 900.0, 100.0)]),
            ("420|TOP|2", &[("gpm", 420.0, 10.0)]),
            ("420|TOP|3", &[("gpm", 400.0, 50.0)]),
            ("440|TOP|1", &[("gpm", 1.0, 1.0)]),
        ]);
        let top = top_mean_changes(&r0, &r1, 2);
        assert_eq!(top.len(), 2);
        assert_eq!(
            (top[0].cell.as_str(), top[0].metric.as_str()),
            ("420|TOP|2", "gpm")
        );
        assert!((top[0].shift_in_std - 2.0).abs() < 1e-12);
        assert_eq!(
            (top[1].cell.as_str(), top[1].metric.as_str()),
            ("420|TOP|1", "dpm")
        );
        assert_eq!(cell_set_changes(&r0, &r1), (1, 1));
    }
}
