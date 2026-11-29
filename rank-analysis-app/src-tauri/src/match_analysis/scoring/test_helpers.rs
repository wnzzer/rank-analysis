//! # 评分单测共用构造器（测试专用）

/// TS `expect(actual).toBeCloseTo(expected, digits)`：`|actual − expected| < 10^−digits / 2`（vitest 默认 digits = 2）
pub(crate) fn assert_close(actual: f64, expected: f64, digits: i32) {
    let tol = 10f64.powi(-digits) / 2.0;
    assert!(
        (actual - expected).abs() < tol,
        "{actual} 与 {expected} 之差不小于 {tol}"
    );
}
