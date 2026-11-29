//! # 时间线几何（TS `timeline/geometry.ts`）
//!
//! 时间格式、距离、按时间插值玩家位置、按分钟取帧。帧粒度为 1 分钟，插值结果只能当"约"用。

use crate::lcu::api::timeline::{SlimFrame, SlimPlayerFrame, SlimTimeline};
use crate::match_analysis::js::{js_hypot, js_int_string, js_round};

/// 毫秒 → `m:ss`（TS `fmtTime`）。
///
/// 参数是 f64：出装卡会传入全场中位数这种带 .5 的毫秒值，与 TS 一样先 `Math.floor` 到秒。
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::timeline::geometry::fmt_time;
/// assert_eq!(fmt_time(872000.0), "14:32");
/// ```
pub fn fmt_time(ms: f64) -> String {
    let s = (ms / 1000.0).floor();
    format!(
        "{}:{:0>2}",
        js_int_string((s / 60.0).floor()),
        js_int_string(s % 60.0)
    )
}

/// 两点欧氏距离（TS `dist`；`Math.hypot` 走 [`js_hypot`]）
pub fn dist(ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    js_hypot(ax - bx, ay - by)
}

/// 地图坐标点（TS `{ x, y }`）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// 某玩家在 `ms` 时刻的位置（TS `positionAt`）。
///
/// 相邻两帧线性插值后 `Math.round`；早于首帧取首帧、晚于末帧取末帧；无该玩家数据时为 `None`。
pub fn position_at(tl: &SlimTimeline, pid: i64, ms: i64) -> Option<Point> {
    let pts: Vec<(i64, &SlimPlayerFrame)> = tl
        .frames
        .iter()
        .filter_map(|f| {
            f.players
                .iter()
                .find(|p| p.participant_id == pid)
                .map(|p| (f.timestamp, p))
        })
        .collect();
    let ms = ms as f64;
    let (t0, p0) = *pts.first()?;
    if ms <= t0 as f64 {
        return Some(Point {
            x: p0.x as f64,
            y: p0.y as f64,
        });
    }
    for w in pts.windows(2) {
        let ((at, ap), (bt, bp)) = (w[0], w[1]);
        if ms <= bt as f64 {
            let r = if bt == at {
                0.0
            } else {
                (ms - at as f64) / (bt as f64 - at as f64)
            };
            return Some(Point {
                x: js_round(ap.x as f64 + (bp.x as f64 - ap.x as f64) * r),
                y: js_round(ap.y as f64 + (bp.y as f64 - ap.y as f64) * r),
            });
        }
    }
    let (_, last) = *pts.last()?;
    Some(Point {
        x: last.x as f64,
        y: last.y as f64,
    })
}

/// 与 `minute` 分钟时间差 ≤30s 的最近帧（TS `frameAtMinute`；等距时取先出现的帧）
pub fn frame_at_minute(tl: &SlimTimeline, minute: i64) -> Option<&SlimFrame> {
    let target = minute * 60000;
    let mut best: Option<&SlimFrame> = None;
    for f in &tl.frames {
        let d = (f.timestamp - target).abs();
        if d <= 30000 && best.is_none_or(|b| d < (b.timestamp - target).abs()) {
            best = Some(f);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::timeline::test_helpers::{at, frame, timeline};

    #[test]
    fn should_format_mm_ss() {
        assert_eq!(fmt_time(0.0), "0:00");
        assert_eq!(fmt_time(90500.0), "1:30");
        assert_eq!(fmt_time(872000.0), "14:32");
    }

    /// Rust 新增：出装卡会把全场中位数（可带 .5 毫秒）传进来，TS 先 floor 到秒
    #[test]
    fn should_floor_fractional_milliseconds() {
        assert_eq!(fmt_time(899999.5), "14:59");
        assert_eq!(fmt_time(59999.0), "0:59");
        assert_eq!(fmt_time(600000.0), "10:00");
    }

    #[test]
    fn should_interpolate_positions_between_frames_and_clamp_at_ends() {
        let tl = timeline(
            vec![
                frame(0, vec![at(1, 0, 0)]),
                frame(60000, vec![at(1, 600, 1200)]),
            ],
            vec![],
        );
        assert_eq!(
            position_at(&tl, 1, 30000),
            Some(Point { x: 300.0, y: 600.0 })
        );
        assert_eq!(
            position_at(&tl, 1, 999999),
            Some(Point {
                x: 600.0,
                y: 1200.0
            })
        );
        assert_eq!(position_at(&tl, 99, 30000), None);
    }

    #[test]
    fn should_pick_frame_near_minute_within_30s() {
        let tl = timeline(
            vec![
                frame(0, vec![]),
                frame(60010, vec![]),
                frame(120020, vec![]),
            ],
            vec![],
        );
        assert_eq!(frame_at_minute(&tl, 1).map(|f| f.timestamp), Some(60010));
        assert!(frame_at_minute(&tl, 5).is_none());
    }

    #[test]
    fn should_compute_distance() {
        assert_eq!(dist(0.0, 0.0, 3.0, 4.0), 5.0);
    }
}
