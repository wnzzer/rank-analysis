//! # 基准累加与样本键（TS `scripts/baseline/aggregate.ts` + `pipeline.ts` 的键生成）
//!
//! - [`Accumulator`]：按格子键累计样本数与 22 个指标的和 / 平方和；[`Accumulator::finalize`] 出均值与总体标准差（各自 `toFixed(4)`）
//! - [`baseline_sample_keys`] / [`threshold_sample_keys`]：一个样本计入的格子键，去重——无分路时位置格与队列格同键，只计一次
//! - [`pearson`]、[`r4`]、[`r4_deciles`]

use std::collections::HashMap;

use crate::match_analysis::js::js_fixed_num;
use crate::match_analysis::scoring::baseline::{
    cell_key, deciles, threshold_key, CellStats, MetricStats, MIN_CELL_SAMPLES,
};
use crate::match_analysis::scoring::metrics::{Metric, END_METRICS, TIMELINE_METRICS};
use crate::match_analysis::scoring::score::PlayerScoringInput;

/// 指标总数（终局 10 + 时间线 12）
pub const METRIC_COUNT: usize = END_METRICS.len() + TIMELINE_METRICS.len();

/// 格子 / 指标的最少样本数（[`MIN_CELL_SAMPLES`] 的无符号版）
pub const MIN_N: u64 = MIN_CELL_SAMPLES.unsigned_abs();

/// TS `Number(x.toFixed(4))`
pub fn r4(x: f64) -> f64 {
    js_fixed_num(x, 4)
}

/// 十分位后逐个 [`r4`]（TS `deciles(list).map(r4)`）
pub fn r4_deciles(values: &[f64]) -> Vec<f64> {
    deciles(values).into_iter().map(r4).collect()
}

/// 指标在样本数组里的下标：终局按 [`END_METRICS`] 顺序在前，时间线按 [`TIMELINE_METRICS`] 顺序在后
pub fn metric_slot(m: Metric) -> usize {
    END_METRICS
        .iter()
        .chain(TIMELINE_METRICS.iter())
        .position(|x| *x == m)
        .expect("22 个指标都在名单里")
}

/// 一名玩家的样本值（TS `{ ...p.end, ...(p.timeline ?? {}) }`）；无时间线时后 12 个为 `None`
pub fn sample_values(p: &PlayerScoringInput) -> [Option<f64>; METRIC_COUNT] {
    let mut out = [None; METRIC_COUNT];
    for (slot, m) in out.iter_mut().zip(END_METRICS) {
        *slot = p.end.get(m);
    }
    if let Some(t) = &p.timeline {
        for (slot, m) in out[END_METRICS.len()..].iter_mut().zip(TIMELINE_METRICS) {
            *slot = t.get(m);
        }
    }
    out
}

/// 单指标的矩（TS `Moments`）
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Moments {
    n: u64,
    sum: f64,
    sum_sq: f64,
}

impl Moments {
    /// 均值与总体标准差（TS `Math.sqrt(Math.max(0, sumSq / n − mean²))`），各自 [`r4`]
    fn stats(&self) -> MetricStats {
        let n = self.n as f64;
        let mean = self.sum / n;
        let var = self.sum_sq / n - mean * mean;
        // JS Math.max(0, NaN) 为 NaN；Rust f64::max 会吞掉 NaN，这里显式保留
        let std = if var.is_nan() {
            f64::NAN
        } else {
            var.max(0.0).sqrt()
        };
        MetricStats {
            mean: r4(mean),
            std: r4(std),
        }
    }
}

/// 一个格子的累计：样本数 + 22 个指标的矩（下标见 [`metric_slot`]）
#[derive(Debug, Clone, Default)]
struct CellAcc {
    n: u64,
    metrics: [Moments; METRIC_COUNT],
}

/// 格子键 → 累计（TS `Accumulator`）
#[derive(Debug, Default)]
pub struct Accumulator {
    cells: HashMap<String, CellAcc>,
}

impl Accumulator {
    /// 把一个样本计入若干格子（TS `addSample`）：每格 n + 1；`None` / 非有限值不计入该指标
    pub fn add_sample(&mut self, keys: &[String], values: &[Option<f64>; METRIC_COUNT]) {
        for key in keys {
            let cell = self.cells.entry(key.clone()).or_default();
            cell.n += 1;
            for (mo, v) in cell.metrics.iter_mut().zip(values) {
                if let Some(v) = v.filter(|v| v.is_finite()) {
                    mo.n += 1;
                    mo.sum += v;
                    mo.sum_sq += v * v;
                }
            }
        }
    }

    /// 产出格子统计（TS `finalizeCells`）：样本数 < `min_n` 的格子与指标都不收录
    pub fn finalize(&self, min_n: u64) -> HashMap<String, CellStats> {
        self.cells
            .iter()
            .filter(|(_, c)| c.n >= min_n)
            .map(|(key, c)| {
                let metrics = END_METRICS
                    .iter()
                    .chain(TIMELINE_METRICS.iter())
                    .zip(&c.metrics)
                    .filter(|(_, mo)| mo.n >= min_n)
                    .map(|(m, mo)| (m.as_str().to_string(), mo.stats()))
                    .collect();
                (
                    key.clone(),
                    CellStats {
                        n: c.n as f64,
                        metrics,
                    },
                )
            })
            .collect()
    }
}

/// 保序去重（TS `[...new Set(keys)]`）
fn uniq(keys: [String; 3]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(3);
    for k in keys {
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

/// 基准样本键（TS `uniq([cellKey(q, pos, champ), cellKey(q, pos, '*'), cellKey(q, '*', '*')])`）
pub fn baseline_sample_keys(queue: i64, pos: &str, champion_id: i64) -> Vec<String> {
    uniq([
        cell_key(queue, pos, &champion_id.to_string()),
        cell_key(queue, pos, "*"),
        cell_key(queue, "*", "*"),
    ])
}

/// 阈值样本键（TS `uniq([thresholdKey(q, pos, mode), thresholdKey(q, '*', mode), thresholdKey('*', '*', mode)])`）
pub fn threshold_sample_keys(queue: i64, pos: &str, with_timeline: bool) -> Vec<String> {
    uniq([
        threshold_key(Some(queue), pos, with_timeline),
        threshold_key(Some(queue), "*", with_timeline),
        threshold_key(None, "*", with_timeline),
    ])
}

/// Pearson 相关（TS `pearson`）：取两侧较短长度；n < 2 或任一侧方差为 0 时为 0。求和顺序同 TS，逐位一致
pub fn pearson(xs: &[f64], ys: &[f64]) -> f64 {
    let n = xs.len().min(ys.len());
    if n < 2 {
        return 0.0;
    }
    let (xs, ys) = (&xs[..n], &ys[..n]);
    let nf = n as f64;
    let mx = xs.iter().fold(0.0, |s, x| s + x) / nf;
    let my = ys.iter().fold(0.0, |s, y| s + y) / nf;
    let (mut cov, mut vx, mut vy) = (0.0, 0.0, 0.0);
    for (x, y) in xs.iter().zip(ys) {
        let (dx, dy) = (x - mx, y - my);
        cov += dx * dy;
        vx += dx * dx;
        vy += dy * dy;
    }
    if vx > 0.0 && vy > 0.0 {
        cov / (vx * vy).sqrt()
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::scoring::baseline::MetricStats;
    use crate::match_analysis::scoring::metrics::Metric;

    fn only(m: Metric, v: Option<f64>) -> [Option<f64>; METRIC_COUNT] {
        let mut x = [None; METRIC_COUNT];
        x[metric_slot(m)] = v;
        x
    }

    /// 终局 / 时间线指标各取互不相同的值，断言每个值落在自己的槽位；无时间线时后 12 槽全为 `None`
    #[test]
    fn should_map_end_and_timeline_metrics_to_their_slots() {
        use crate::match_analysis::position::TeamPosition;
        use crate::match_analysis::scoring::metrics::{EndMetricValues, TimelineMetricValues};

        let mut p = PlayerScoringInput {
            participant_id: 1,
            team_id: 100,
            win: true,
            position: TeamPosition::Top,
            champion_id: 1,
            end: EndMetricValues {
                dpm: Some(1.0),
                gpm: Some(2.0),
                csm: Some(3.0),
                kda: Some(4.0),
                kill_participation: Some(5.0),
                deaths_per_min: Some(6.0),
                vision_per_min: Some(7.0),
                damage_per_gold: Some(8.0),
                objective_damage_per_min: Some(9.0),
                cc_per_min: Some(10.0),
            },
            timeline: Some(TimelineMetricValues {
                gold_diff14: Some(101.0),
                xp_diff14: Some(102.0),
                cs_diff14: Some(103.0),
                death_cost_per_min: Some(104.0),
                lane_death_responsibility: Some(105.0),
                fight_absence_rate: Some(106.0),
                fight_first_death_rate: Some(107.0),
                objective_participation: Some(108.0),
                control_wards_per_min: Some(109.0),
                gank_kills: Some(110.0),
                roam_kills: Some(111.0),
                partner_absences: Some(112.0),
            }),
            deaths: None,
        };
        let expected = [
            (Metric::Dpm, 1.0),
            (Metric::Gpm, 2.0),
            (Metric::Csm, 3.0),
            (Metric::Kda, 4.0),
            (Metric::KillParticipation, 5.0),
            (Metric::DeathsPerMin, 6.0),
            (Metric::VisionPerMin, 7.0),
            (Metric::DamagePerGold, 8.0),
            (Metric::ObjectiveDamagePerMin, 9.0),
            (Metric::CcPerMin, 10.0),
            (Metric::GoldDiff14, 101.0),
            (Metric::XpDiff14, 102.0),
            (Metric::CsDiff14, 103.0),
            (Metric::DeathCostPerMin, 104.0),
            (Metric::LaneDeathResponsibility, 105.0),
            (Metric::FightAbsenceRate, 106.0),
            (Metric::FightFirstDeathRate, 107.0),
            (Metric::ObjectiveParticipation, 108.0),
            (Metric::ControlWardsPerMin, 109.0),
            (Metric::GankKills, 110.0),
            (Metric::RoamKills, 111.0),
            (Metric::PartnerAbsences, 112.0),
        ];
        let v = sample_values(&p);
        for (m, x) in expected {
            assert_eq!(v[metric_slot(m)], Some(x), "{}", m.as_str());
        }
        p.timeline = None;
        let v = sample_values(&p);
        for (m, x) in expected {
            let want = if m.is_end() { Some(x) } else { None };
            assert_eq!(v[metric_slot(m)], want, "{}", m.as_str());
        }
    }

    fn keys(ks: &[&str]) -> Vec<String> {
        ks.iter().map(|k| k.to_string()).collect()
    }

    /// TS aggregate.spec：均值与总体标准差；缺失值不计入指标样本
    #[test]
    fn should_compute_mean_and_population_std_and_skip_missing_values() {
        let mut acc = Accumulator::default();
        acc.add_sample(&keys(&["a", "b"]), &only(Metric::Gpm, Some(1.0)));
        acc.add_sample(&keys(&["a", "b"]), &only(Metric::Gpm, Some(3.0)));
        acc.add_sample(&keys(&["a"]), &only(Metric::Gpm, None));
        let f2 = acc.finalize(2);
        assert_eq!(f2["a"].n, 3.0);
        assert_eq!(f2["a"].metrics.len(), 1);
        assert_eq!(
            f2["a"].metrics["gpm"],
            MetricStats {
                mean: 2.0,
                std: 1.0
            }
        );
        let f3 = acc.finalize(3);
        assert_eq!(f3["a"].n, 3.0);
        assert!(f3["a"].metrics.is_empty());
        assert!(!f3.contains_key("b"));
        assert!(!acc.finalize(4).contains_key("a"));
    }

    #[test]
    fn should_skip_non_finite_values_but_count_the_sample() {
        let mut acc = Accumulator::default();
        for v in [f64::NAN, f64::INFINITY, 2.0, 4.0] {
            acc.add_sample(&keys(&["a"]), &only(Metric::Dpm, Some(v)));
        }
        let f = acc.finalize(2);
        assert_eq!(f["a"].n, 4.0);
        assert_eq!(
            f["a"].metrics["dpm"],
            MetricStats {
                mean: 3.0,
                std: 1.0
            }
        );
    }

    #[test]
    fn should_round_to_four_decimals_like_js_and_clamp_negative_variance() {
        assert_eq!(r4(1.0 / 3.0), 0.3333);
        assert_eq!(r4(0.00005), 0.0001);
        let mut acc = Accumulator::default();
        for _ in 0..3 {
            acc.add_sample(&keys(&["a"]), &only(Metric::Kda, Some(0.1)));
        }
        let s = acc.finalize(1)["a"].metrics["kda"];
        assert_eq!(s.mean, 0.1);
        assert_eq!(s.std, 0.0);
    }

    #[test]
    fn should_place_end_metrics_before_timeline_metrics() {
        assert_eq!(metric_slot(Metric::Dpm), 0);
        assert_eq!(metric_slot(Metric::CcPerMin), 9);
        assert_eq!(metric_slot(Metric::GoldDiff14), 10);
        assert_eq!(metric_slot(Metric::PartnerAbsences), METRIC_COUNT - 1);
        assert_eq!(METRIC_COUNT, 22);
        assert_eq!(MIN_N, 50);
    }

    #[test]
    fn should_dedupe_sample_keys_when_position_is_star() {
        assert_eq!(
            baseline_sample_keys(420, "TOP", 86),
            keys(&["420|TOP|86", "420|TOP|*", "420|*|*"])
        );
        assert_eq!(
            baseline_sample_keys(450, "*", 86),
            keys(&["450|*|86", "450|*|*"])
        );
        assert_eq!(
            threshold_sample_keys(420, "MIDDLE", false),
            keys(&["420|MIDDLE|notl", "420|*|notl", "*|*|notl"])
        );
        assert_eq!(
            threshold_sample_keys(450, "*", true),
            keys(&["450|*|tl", "*|*|tl"])
        );
        // 去重后每格只计一次
        let mut acc = Accumulator::default();
        acc.add_sample(
            &baseline_sample_keys(450, "*", 86),
            &only(Metric::Gpm, Some(1.0)),
        );
        let f = acc.finalize(1);
        assert_eq!(f["450|*|*"].n, 1.0);
    }

    /// TS aggregate.spec：pearson
    #[test]
    fn should_compute_pearson_like_ts() {
        assert!((pearson(&[1.0, 2.0, 3.0], &[1.0, 2.0, 3.0]) - 1.0).abs() < 1e-12);
        assert!((pearson(&[1.0, 2.0, 3.0], &[3.0, 2.0, 1.0]) + 1.0).abs() < 1e-12);
        assert_eq!(pearson(&[1.0, 1.0, 1.0], &[1.0, 2.0, 3.0]), 0.0);
        assert_eq!(pearson(&[1.0], &[1.0]), 0.0);
        // 长度不同取较短的
        assert!((pearson(&[1.0, 2.0, 3.0, 99.0], &[1.0, 2.0, 3.0]) - 1.0).abs() < 1e-12);
    }

    /// TS deciles 边界：线性插值，idx = q·(n−1)；再逐个 toFixed(4)
    #[test]
    fn should_take_deciles_like_ts_and_round_them() {
        assert_eq!(
            r4_deciles(&[5.0, 1.0, 4.0, 2.0, 3.0]),
            vec![1.4, 1.8, 2.2, 2.6, 3.0, 3.4, 3.8, 4.2, 4.6]
        );
        assert_eq!(r4_deciles(&[7.0]), vec![7.0; 9]);
        assert_eq!(
            r4_deciles(&[0.0, 1.0]),
            vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9]
        );
    }
}
