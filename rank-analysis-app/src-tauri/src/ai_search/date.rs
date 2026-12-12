//! # 日期计算（TS `toISOString().slice(0, 10)`、`setUTCDate`、`Date.UTC` 的等价物）
//!
//! 日历算术本身与时区无关：对局搜索的「今天」由调用方传入**本地**日期（计划主控修订 R1），
//! 提示词换算示例、时间窗钳制与缓存键共用它；`utc_date` / `iso_timestamp` 只用于
//! 需要 UTC 时间戳的场景（如标签建议的 `generatedAt`）。
//! 只处理 0000–9999 年（`toISOString` 的四位年份段）。

use std::time::{SystemTime, UNIX_EPOCH};

const MS_PER_DAY: i64 = 86_400_000;

/// 公历日期 → 1970-01-01 起的天数（Howard Hinnant `days_from_civil`）
///
/// 月份从 1 起；月、日越界时按 JS `Date.UTC` 顺延：`(2026, 0, 15)` = 2025-12-15，`(2026, 3, 0)` = 2026-02-28。
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y + (m - 1).div_euclid(12);
    let m = (m - 1).rem_euclid(12) + 1;
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + (d - 1)
}

/// 天数 → 公历 `(年, 月, 日)`，月份从 1 起
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn ymd(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// 解析 `YYYY-MM-DD`；格式不对为 `None`（不校验月日范围）
pub fn parse_ymd(s: &str) -> Option<(i64, i64, i64)> {
    let mut it = s.split('-');
    let y = it.next()?.parse().ok()?;
    let m = it.next()?.parse().ok()?;
    let d = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((y, m, d))
}

/// 当前 Unix 毫秒；系统时钟早于 1970 时为 0
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// TS `new Date(ms).toISOString().slice(0, 10)`
pub fn utc_date(ms: i64) -> String {
    ymd(ms.div_euclid(MS_PER_DAY))
}

/// TS `new Date(ms).toISOString()`（`YYYY-MM-DDTHH:MM:SS.mmmZ`）
pub fn iso_timestamp(ms: i64) -> String {
    let rem = ms.rem_euclid(MS_PER_DAY);
    let (h, mi, s, milli) = (
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000,
    );
    format!("{}T{h:02}:{mi:02}:{s:02}.{milli:03}Z", utc_date(ms))
}

/// 内部生成的 `today` 恒合法；万一不合法按 1970-01-01（TS 会抛 RangeError，这里不 panic）
fn today_parts(today: &str) -> (i64, i64, i64) {
    parse_ymd(today).unwrap_or((1970, 1, 1))
}

/// TS `daysAgo(n)`：`today` 往前 `n` 天
pub fn days_ago(today: &str, n: i64) -> String {
    let (y, m, d) = today_parts(today);
    ymd(days_from_civil(y, m, d) - n)
}

/// 上个月的中文叫法（如「8月」）：取「上月 1 日」的月份，与 `prev_month_range_json` 同一口径
///
/// 修掉原 TS `setUTCMonth(month - 1)` 的溢出（3-31 会得到 3-3 →「3月」；计划主控修订 R3，TS 侧已在对拍提交同口径修复）。
pub fn prev_month_cn(today: &str) -> String {
    let (y, m, _) = today_parts(today);
    let (_, pm, _) = civil_from_days(days_from_civil(y, m - 1, 1));
    format!("{pm}月")
}

/// TS `prevMonthRangeJson`：`{"from":"<上月 1 日>","to":"<上月末日>"}`
pub fn prev_month_range_json(today: &str) -> String {
    let (y, m, _) = today_parts(today);
    let first = ymd(days_from_civil(y, m - 1, 1));
    let last = ymd(days_from_civil(y, m, 0));
    format!("{{\"from\":\"{first}\",\"to\":\"{last}\"}}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_and_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        for (y, m, d) in [
            (2024, 2, 29),
            (2000, 3, 1),
            (1999, 12, 31),
            (2026, 12, 11),
            (1, 1, 1),
        ] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        assert_eq!(utc_date(-1), "1969-12-31");
    }

    #[test]
    fn days_ago_matches_js() {
        // node：setUTCDate(getUTCDate() - n)
        assert_eq!(days_ago("2026-09-01", 30), "2026-08-02");
        assert_eq!(days_ago("2026-09-01", 7), "2026-08-25");
        assert_eq!(days_ago("2026-09-01", 3), "2026-08-29");
        assert_eq!(days_ago("2024-03-01", 1), "2024-02-29");
        assert_eq!(days_ago("2026-01-02", 30), "2025-12-03");
    }

    #[test]
    fn prev_month_cn_uses_first_of_previous_month() {
        for (today, want) in [
            ("2026-03-31", "2月"),
            ("2026-01-31", "12月"),
            ("2026-01-15", "12月"),
            ("2024-03-30", "2月"),
            ("2026-12-11", "11月"),
            ("2026-09-01", "8月"),
            ("2026-05-31", "4月"),
        ] {
            assert_eq!(prev_month_cn(today), want, "{today}");
        }
    }

    #[test]
    fn prev_month_range_json_matches_js() {
        assert_eq!(
            prev_month_range_json("2026-03-31"),
            r#"{"from":"2026-02-01","to":"2026-02-28"}"#
        );
        assert_eq!(
            prev_month_range_json("2026-01-15"),
            r#"{"from":"2025-12-01","to":"2025-12-31"}"#
        );
        assert_eq!(
            prev_month_range_json("2024-03-30"),
            r#"{"from":"2024-02-01","to":"2024-02-29"}"#
        );
        assert_eq!(
            prev_month_range_json("2026-09-01"),
            r#"{"from":"2026-08-01","to":"2026-08-31"}"#
        );
    }

    #[test]
    fn iso_timestamp_matches_js() {
        assert_eq!(iso_timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_timestamp(1_765_411_200_123), "2025-12-11T00:00:00.123Z");
        assert_eq!(iso_timestamp(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(iso_timestamp(1_709_251_199_999), "2024-02-29T23:59:59.999Z");
    }

    #[test]
    fn parse_ymd_rejects_garbage() {
        assert_eq!(parse_ymd("2026-09-01"), Some((2026, 9, 1)));
        assert_eq!(parse_ymd("2026-09"), None);
        assert_eq!(parse_ymd("2026-09-01-02"), None);
        assert_eq!(parse_ymd("abc"), None);
    }
}
