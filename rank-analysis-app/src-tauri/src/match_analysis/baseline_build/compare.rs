//! # R₀ 对拍比较器（规格「两阶段验收 / R₀」）与 R₀ → R₁ 均值变化报告
//!
//! [`compare_json`]：逐键比较两份 JSON，数值容差 [`PARITY_TOL`]（两侧都是整数时必须逐值相等），键集合、数组长度、
//! 字符串、布尔必须完全一致；`ignore` 里的 JSON 指针（如 `/meta/builtAt`）整棵跳过。容差写死，不做成参数

use serde_json::Value;

use crate::match_analysis::scoring::baseline::{Baseline, STD_FLOOR};

/// R₀ 数值容差（规格「数值容差 1e-9」）
pub const PARITY_TOL: f64 = 1e-9;

/// 逐键比较；返回差异描述（JSON 指针 + 期望 / 实际），为空即一致
pub fn compare_json(expected: &Value, actual: &Value, ignore: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    walk("", expected, actual, ignore, &mut out);
    out
}

fn walk(path: &str, e: &Value, a: &Value, ignore: &[&str], out: &mut Vec<String>) {
    if ignore.contains(&path) {
        return;
    }
    match (e, a) {
        (Value::Object(me), Value::Object(ma)) => {
            for (k, ve) in me {
                let p = format!("{path}/{k}");
                match ma.get(k) {
                    Some(va) => walk(&p, ve, va, ignore, out),
                    None if !ignore.contains(&p.as_str()) => out.push(format!("{p}：实际缺少")),
                    None => {}
                }
            }
            for k in ma.keys().filter(|k| !me.contains_key(*k)) {
                let p = format!("{path}/{k}");
                if !ignore.contains(&p.as_str()) {
                    out.push(format!("{p}：实际多出"));
                }
            }
        }
        (Value::Array(ae), Value::Array(aa)) => {
            if ae.len() != aa.len() {
                out.push(format!("{path}：数组长度 {} ≠ {}", ae.len(), aa.len()));
                return;
            }
            for (i, (x, y)) in ae.iter().zip(aa).enumerate() {
                walk(&format!("{path}/{i}"), x, y, ignore, out);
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
                out.push(format!("{path}：期望 {x} 实际 {y}"));
            }
        }
        _ => {
            if e != a {
                out.push(format!("{path}：期望 {e} 实际 {a}"));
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
