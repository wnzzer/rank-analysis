//! # 国服大盘基准构建（TS `scripts/baseline/`，子项目 3a）
//!
//! 读取侧在 `scoring::baseline`，本模块是写入侧，供 `examples/baseline_*` 离线程序共用：
//!
//! - `aggregate`：矩累加、样本键、Pearson（TS `aggregate.ts` + `pipeline.ts` 的键生成）
//! - `corpus`：语料读取（TS `corpus.ts#parseGamesJsonl` + `pipeline.ts#loadCorpus`）与两种装配口径
//! - `pipeline`：基准库、阈值、合理性检查（TS `pipeline.ts` / `sanity.eval.ts`）
//! - `compare`：R₀ 对拍的 JSON 逐键比较（子项目 2 随 TS 脚本一起删）
//! - `report`：标签分布（TS `distribution.eval.ts`）与 P3-L1 频率核对（原 `examples/label_freq`）
//!
//! 只被 examples 调用，不接 command，线上行为不变。

pub mod aggregate;
pub mod compare;
pub mod corpus;
pub mod pipeline;
pub mod report;

use std::path::Path;

use serde_json::Value;

/// examples 的默认 raw 目录（相对 `src-tauri/`）
pub const DEFAULT_RAW_DIR: &str = "../scripts/baseline/raw";
/// examples 的默认基准目录（相对 `src-tauri/`；入库数据，`DEFAULT_SCORING_DATA` 的来源）
pub const DEFAULT_DATA_DIR: &str = "../src/data/baseline";

/// 2^53：JS 安全整数上界
const JS_SAFE_INT: f64 = 9_007_199_254_740_992.0;

/// 按 JS `JSON.stringify` 的数字口径输出紧凑 JSON：整数值的 f64（|x| < 2^53）写成整数（`-0` 写成 `0`），其余原样；
/// 对象键按字典序（serde_json 默认 `Map` 即有序），输出可复现
///
/// # 适用范围
/// 这不是通用的 `JSON.stringify`：JS 对 [1e-7, 1e-6) 的小数与 [2^53, 1e21) 的整数值浮点用另一种写法，
/// 这里的输出与之不同。只有值已经过 `r4` 取整、或为计数时才与 JS 逐字节一致；
/// 不要拿它对未取整数据做字节比对
pub fn to_js_json(v: &Value) -> String {
    serde_json::to_string(&js_numbers(v)).expect("Value 总能序列化")
}

fn js_numbers(v: &Value) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < JS_SAFE_INT => Value::from(f as i64),
            _ => v.clone(),
        },
        Value::Array(a) => Value::Array(a.iter().map(js_numbers).collect()),
        Value::Object(m) => {
            Value::Object(m.iter().map(|(k, x)| (k.clone(), js_numbers(x))).collect())
        }
        _ => v.clone(),
    }
}

/// UTC 毫秒时间戳 → JS `Date#toISOString`，如 `2023-11-14T22:13:20.000Z`（公历换算同 Howard Hinnant `civil_from_days`）
pub fn iso_utc(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let rem = ms % 86_400_000;
    let (h, mi, s, milli) = (
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000,
    );
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z")
}

/// 当前 UTC 毫秒时间戳
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 当前时间的 ISO 串（TS `new Date().toISOString()`，`meta.builtAt` 用）
pub fn now_iso() -> String {
    iso_utc(now_ms())
}

/// 原子写文件：先写 `<path>.tmp` 再改名（Windows 上 `rename` 覆盖已有文件），父目录不存在时先建
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// 本进程峰值工作集（MB，Windows）；其他平台 `None`。性能只记录不设门槛（规格「测试 / 性能」）
#[cfg(windows)]
pub fn peak_memory_mb() -> Option<f64> {
    use winapi::um::processthreadsapi::GetCurrentProcess;
    use winapi::um::psapi::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    // SAFETY: 全零是 PROCESS_MEMORY_COUNTERS（纯数值字段）的合法初值；传本进程伪句柄与结构体大小，系统只写这一块内存
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: 同上
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size) };
    if ok != 0 {
        Some(c.PeakWorkingSetSize as f64 / 1_048_576.0)
    } else {
        None
    }
}

/// 本进程峰值工作集（MB）；非 Windows 平台不统计
#[cfg(not(windows))]
pub fn peak_memory_mb() -> Option<f64> {
    None
}

/// 跨子模块共用的单测夹具（pipeline / report 单测共用）
#[cfg(test)]
pub(crate) mod test_helpers {
    use super::corpus::CorpusGame;
    use crate::match_analysis::position::TeamPosition;
    use crate::match_analysis::scoring::metrics::EndMetricValues;
    use crate::match_analysis::scoring::score::{PlayerScoringInput, ScoringContext};

    /// 每队按 participantId 依次上 / 野 / 中 / 下 / 辅
    pub(crate) const LANES: [TeamPosition; 5] = [
        TeamPosition::Top,
        TeamPosition::Jungle,
        TeamPosition::Middle,
        TeamPosition::Bottom,
        TeamPosition::Utility,
    ];

    /// 一名玩家：pid 1–5 为 100 队；只给 gpm / dpm 两个终局指标，无时间线
    pub(crate) fn player(
        pid: i64,
        win: bool,
        position: TeamPosition,
        champion_id: i64,
        gpm: f64,
    ) -> PlayerScoringInput {
        PlayerScoringInput {
            participant_id: pid,
            team_id: if pid <= 5 { 100 } else { 200 },
            win,
            position,
            champion_id,
            end: EndMetricValues {
                gpm: Some(gpm),
                dpm: Some(gpm * 2.0),
                ..EndMetricValues::default()
            },
            timeline: None,
            deaths: None,
        }
    }

    /// 标准 10 人局：100 队胜；有分路时位置按 [`LANES`]，否则未知；英雄 id = pid，gpm = base + pid；KDA 全为 0/1/0
    pub(crate) fn ten_player_game(queue_id: i64, has_lanes: bool, base_gpm: f64) -> CorpusGame {
        let end = (1..=10)
            .map(|pid| {
                let pos = if has_lanes {
                    LANES[((pid - 1) % 5) as usize]
                } else {
                    TeamPosition::Unknown
                };
                player(pid, pid <= 5, pos, pid, base_gpm + pid as f64)
            })
            .collect();
        CorpusGame {
            queue_id,
            game_version: "16.22.836.1077".to_string(),
            ctx: ScoringContext {
                queue_id,
                has_lanes,
            },
            kda: (1..=10).map(|pid| (pid, 0, 1, 0)).collect(),
            end,
            tl: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn should_write_integral_floats_as_integers_and_sort_keys() {
        let v = json!({ "b": 2.0, "a": [1.5, -0.0, 3.0, 71362.0], "c": { "n": 50.0 } });
        assert_eq!(
            to_js_json(&v),
            r#"{"a":[1.5,0,3,71362],"b":2,"c":{"n":50}}"#
        );
    }

    #[test]
    fn should_format_iso_utc_like_js() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(1_700_000_000_000), "2023-11-14T22:13:20.000Z");
        assert_eq!(iso_utc(951_782_400_123), "2000-02-29T00:00:00.123Z");
    }

    #[test]
    fn should_write_atomically_and_create_parent_dirs() {
        let dir = std::env::temp_dir().join(format!("bb-write-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("sub").join("x.json");
        write_atomic(&file, "1").unwrap();
        write_atomic(&file, "2").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "2");
        assert!(!dir.join("sub").join("x.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
