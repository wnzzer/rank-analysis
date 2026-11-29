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
