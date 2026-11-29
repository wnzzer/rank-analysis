//! # 评分单测共用构造器（测试专用）

/// TS `expect(actual).toBeCloseTo(expected, digits)`：`|actual − expected| < 10^−digits / 2`（vitest 默认 digits = 2）
pub(crate) fn assert_close(actual: f64, expected: f64, digits: i32) {
    let tol = 10f64.powi(-digits) / 2.0;
    assert!(
        (actual - expected).abs() < tol,
        "{actual} 与 {expected} 之差不小于 {tol}"
    );
}

use std::collections::HashMap;

use super::baseline::ThresholdCell;

/// TS `labels.spec.ts` 的阈值格 `TH`：P20 = −0.5、P30 = −0.3、P40 = −0.1、P50 = 0、P60 = 0.15、P70 = 0.3、P80 = 0.5、P90 = 0.8；
/// 对线 P10 = −1.5、死亡质量 P10 = −1.4、团战 P10 = −1.2、发育 P60 = 0.3、对线 P90 = 1.5
pub(crate) fn label_threshold_cell() -> ThresholdCell {
    let sub: HashMap<String, Vec<f64>> = [
        (
            "lane",
            vec![-1.5, -1.0, -0.6, -0.3, 0.0, 0.3, 0.6, 1.0, 1.5],
        ),
        (
            "deathQuality",
            vec![-1.4, -1.0, -0.6, -0.3, 0.0, 0.3, 0.6, 1.0, 1.4],
        ),
        (
            "teamfight",
            vec![-1.2, -0.8, -0.5, -0.2, 0.0, 0.2, 0.5, 0.8, 1.2],
        ),
        (
            "growth",
            vec![-1.2, -0.8, -0.5, -0.2, 0.0, 0.3, 0.5, 0.8, 1.2],
        ),
    ]
    .into_iter()
    .map(|(k, d)| (k.to_string(), d))
    .collect();
    ThresholdCell {
        n: 1000.0,
        total: vec![-0.8, -0.5, -0.3, -0.1, 0.0, 0.15, 0.3, 0.5, 0.8],
        sub,
    }
}

use serde_json::Value;

use super::baseline::{Baseline, CellStats, MetricStats, ScoringData, Thresholds};
use super::metrics::{EndMetricValues, TimelineMetricValues, END_METRICS, TIMELINE_METRICS};

/// TS `scorePlayers.spec.ts` 的 `DATA`：单位基准（`420|*|*` 格所有指标 mean 0 / std 1，z = 原值）+ `*|*|tl` 阈值格
pub(crate) fn unit_scoring_data() -> ScoringData {
    let metrics: HashMap<String, MetricStats> = END_METRICS
        .iter()
        .chain(TIMELINE_METRICS.iter())
        .map(|m| {
            (
                m.as_str().to_string(),
                MetricStats {
                    mean: 0.0,
                    std: 1.0,
                },
            )
        })
        .collect();
    ScoringData {
        baseline: Baseline {
            meta: Value::Null,
            cells: HashMap::from([("420|*|*".to_string(), CellStats { n: 1000.0, metrics })]),
        },
        thresholds: Thresholds {
            meta: Value::Null,
            cells: HashMap::from([("*|*|tl".to_string(), label_threshold_cell())]),
        },
    }
}

/// TS `zeroEnd()`：全部终局指标为 0
pub(crate) fn zero_end_metrics() -> EndMetricValues {
    EndMetricValues {
        dpm: Some(0.0),
        gpm: Some(0.0),
        csm: Some(0.0),
        kda: Some(0.0),
        kill_participation: Some(0.0),
        deaths_per_min: Some(0.0),
        vision_per_min: Some(0.0),
        damage_per_gold: Some(0.0),
        objective_damage_per_min: Some(0.0),
        cc_per_min: Some(0.0),
    }
}

/// TS `zeroTl()`：全部时间线指标为 0
pub(crate) fn zero_timeline_metrics() -> TimelineMetricValues {
    TimelineMetricValues {
        gold_diff14: Some(0.0),
        xp_diff14: Some(0.0),
        cs_diff14: Some(0.0),
        death_cost_per_min: Some(0.0),
        lane_death_responsibility: Some(0.0),
        fight_absence_rate: Some(0.0),
        fight_first_death_rate: Some(0.0),
        objective_participation: Some(0.0),
        control_wards_per_min: Some(0.0),
        gank_kills: Some(0.0),
        roam_kills: Some(0.0),
        partner_absences: Some(0.0),
    }
}
