//! P2-F2 复活常数核实：在真实时间线上检查估算阵亡区间里有没有本人「活着才可能有」的事件。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example respawn_check -- [--goldens <LCU v3 黄金目录>]… [--ablation <ablation 目录>]
//!
//! - `--goldens`：读目录下 `kind: "lcu"` 黄金的 `expected.remappedTimeline`（可给多次）
//! - `--ablation`：读 `<目录>/games/*.DETAILS.json.gz`（SGP 原始 DETAILS，`slim_from_raw` 裁剪）
//!
//! 违例信号（区间 = `[t_kill, t_kill + respawn_ms)`）：区间内再次阵亡（零宽限）；插眼 / 排眼（t > t_kill + 1 秒）；
//! 击杀（t > t_kill + 10 秒）。违例率 = 有任一信号的阵亡 / 全部阵亡，> 1% 退出码 1。
//!
//! **助攻不是存活信号**（2026-11-29 实测：首轮 357 例违例里 332 例是助攻，区间缩到 50% 违例率仍有 26.3‰，
//! 塞恩 9/31；残留技能 / 召唤物 / 持续伤害都能让阵亡者在死后很久仍被记助攻），只单列一行「助攻（非存活信号）」供参考，不进门槛。
//! 只打印聚合数字（不含玩家名 / puuid）。

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use rank_analysis_lib::lcu::api::timeline::{
    slim_from_raw, RawDetailsJson, SlimEvent, SlimTimeline,
};
use rank_analysis_lib::match_analysis::timeline::respawn::{
    dead_intervals, level_at, DeadInterval,
};
use serde_json::Value;

/// 违例率上限
const MAX_VIOLATION_RATE: f64 = 0.01;
/// 插眼 / 排眼的宽限（毫秒）
const WARD_GRACE_MS: i64 = 1000;
/// 击杀 / 助攻的宽限（毫秒）：死后仍可能有持续伤害击杀
const KILL_GRACE_MS: i64 = 10000;
/// slack 统计只看区间终点后这么久（毫秒）以内的首个主动事件
const SLACK_WINDOW_MS: i64 = 120000;

/// 本人在估算阵亡区间内可能出现的事件类别
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Signal {
    /// 再次阵亡（零宽限）——存活信号
    Redeath,
    /// 击杀（宽限 10 秒）——存活信号
    Kill,
    /// 插眼（宽限 1 秒）——存活信号
    WardPlaced,
    /// 排眼（宽限 1 秒）——存活信号
    WardKill,
    /// 助攻（宽限 10 秒）——**非存活信号**，只做参考统计
    Assist,
}

impl Signal {
    fn label(self) -> &'static str {
        match self {
            Signal::Redeath => "再次阵亡",
            Signal::Kill => "击杀",
            Signal::WardPlaced => "插眼",
            Signal::WardKill => "排眼",
            Signal::Assist => "助攻",
        }
    }

    fn grace_ms(self) -> i64 {
        match self {
            Signal::Redeath => 0,
            Signal::Kill | Signal::Assist => KILL_GRACE_MS,
            Signal::WardPlaced | Signal::WardKill => WARD_GRACE_MS,
        }
    }

    /// 是否算「活着才可能有」（进违例门槛）
    fn is_life_signal(self) -> bool {
        self != Signal::Assist
    }
}

/// 把一条事件归到 `pid` 的信号类别（时刻, 类别）；与本人无关的事件为 `None`。
/// 同一条击杀里本人既是受害者又是助攻者不可能，受害者优先。
fn classify(e: &SlimEvent, pid: i64) -> Option<(i64, Signal)> {
    match e {
        SlimEvent::ChampionKill {
            timestamp,
            victim_id,
            killer_id,
            assisting,
            ..
        } => {
            if *victim_id == pid {
                Some((*timestamp, Signal::Redeath))
            } else if *killer_id == pid {
                Some((*timestamp, Signal::Kill))
            } else if assisting.contains(&pid) {
                Some((*timestamp, Signal::Assist))
            } else {
                None
            }
        }
        SlimEvent::WardPlaced {
            timestamp,
            creator_id,
            ..
        } if *creator_id == pid => Some((*timestamp, Signal::WardPlaced)),
        SlimEvent::WardKill {
            timestamp,
            killer_id,
            ..
        } if *killer_id == pid => Some((*timestamp, Signal::WardKill)),
        _ => None,
    }
}

/// 某玩家在 `(start + 宽限, until)` 内、类别满足 `accept` 的首个事件（时刻, 类别）；宽限按类别取
fn first_signal(
    tl: &SlimTimeline,
    pid: i64,
    start: i64,
    until: f64,
    accept: impl Fn(Signal) -> bool,
) -> Option<(i64, Signal)> {
    tl.events
        .iter()
        .filter_map(|e| classify(e, pid))
        .filter(|&(t, s)| accept(s) && t > start + s.grace_ms() && (t as f64) < until)
        .min_by_key(|&(t, s)| (t, s))
}

/// 一次阵亡的违例信号：估算区间内本人的首个存活信号（不含助攻）
fn violation(tl: &SlimTimeline, d: &DeadInterval) -> Option<(i64, Signal)> {
    first_signal(tl, d.participant_id, d.start, d.end, Signal::is_life_signal)
}

/// 等级段 / 时间段标签
fn level_bucket(level: i64) -> &'static str {
    match level {
        i64::MIN..=6 => "1-6 级",
        7..=12 => "7-12 级",
        _ => "13-18 级",
    }
}

fn minute_bucket(ms: i64) -> &'static str {
    match ms / 60000 {
        i64::MIN..=14 => "<15 分",
        15..=29 => "15-30 分",
        _ => "≥30 分",
    }
}

/// 汇总
#[derive(Default)]
struct Stats {
    deaths: usize,
    violations: usize,
    /// 估算区间内（宽限后）有本人助攻的阵亡数：非存活信号，只做参考
    assist_in_interval: usize,
    by_signal: BTreeMap<&'static str, usize>,
    by_bucket: BTreeMap<String, (usize, usize)>,
    slack_ms: Vec<f64>,
}

impl Stats {
    fn add_timeline(&mut self, tl: &SlimTimeline) {
        for d in dead_intervals(tl) {
            self.add_death(tl, &d);
        }
    }

    fn add_death(&mut self, tl: &SlimTimeline, d: &DeadInterval) {
        self.deaths += 1;
        let level = level_at(tl, d.participant_id, d.start);
        let key = format!("{} / {}", level_bucket(level), minute_bucket(d.start));
        let entry = self.by_bucket.entry(key).or_insert((0, 0));
        entry.0 += 1;
        if first_signal(tl, d.participant_id, d.start, d.end, |s| {
            s == Signal::Assist
        })
        .is_some()
        {
            self.assist_in_interval += 1;
        }
        if let Some((_, kind)) = violation(tl, d) {
            self.violations += 1;
            entry.1 += 1;
            *self.by_signal.entry(kind.label()).or_insert(0) += 1;
        } else if let Some((t, _)) = first_signal(
            tl,
            d.participant_id,
            d.start,
            d.end + SLACK_WINDOW_MS as f64,
            |s| s.is_life_signal() && s != Signal::Redeath,
        ) {
            self.slack_ms.push(t as f64 - d.end);
        }
    }
}

fn read_gz_json(path: &Path) -> Option<Value> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    GzDecoder::new(file).read_to_string(&mut text).ok()?;
    serde_json::from_str(&text).ok()
}

fn percentile_secs(sorted: &[f64], q: f64) -> String {
    if sorted.is_empty() {
        return "—".to_string();
    }
    let i = ((sorted.len() - 1) as f64 * q) as usize;
    format!("{}s", (sorted[i] / 1000.0) as i64)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut goldens, mut ablation): (Vec<PathBuf>, Option<PathBuf>) = (Vec::new(), None);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match (a.as_str(), it.next()) {
            ("--goldens", Some(d)) => goldens.push(PathBuf::from(d)),
            ("--ablation", Some(d)) => ablation = Some(PathBuf::from(d)),
            _ => {
                eprintln!("用法：respawn_check [--goldens <目录>]… [--ablation <目录>]");
                std::process::exit(2);
            }
        }
    }
    let mut stats = Stats::default();
    let mut timelines = 0usize;
    for dir in &goldens {
        let Ok(rd) = std::fs::read_dir(dir) else {
            eprintln!("读目录失败 {}", dir.display());
            std::process::exit(1);
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.to_string_lossy().ends_with(".golden.json") {
                continue;
            }
            let Some(v) = std::fs::read_to_string(&p)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            else {
                continue;
            };
            if v["kind"] != "lcu" {
                continue;
            }
            if let Ok(Some(tl)) = serde_json::from_value::<Option<SlimTimeline>>(
                v["expected"]["remappedTimeline"].clone(),
            ) {
                stats.add_timeline(&tl);
                timelines += 1;
            }
        }
    }
    if let Some(dir) = &ablation {
        let games = dir.join("games");
        let Ok(rd) = std::fs::read_dir(&games) else {
            eprintln!("读目录失败 {}", games.display());
            std::process::exit(1);
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.to_string_lossy().ends_with(".DETAILS.json.gz") {
                continue;
            }
            let Some(mut v) = read_gz_json(&p) else {
                continue;
            };
            if let Ok(raw) = serde_json::from_value::<RawDetailsJson>(v["json"].take()) {
                stats.add_timeline(&slim_from_raw(raw, &HashMap::new()));
                timelines += 1;
            }
        }
    }
    if stats.deaths == 0 {
        eprintln!("[失败] 没有读到任何阵亡");
        std::process::exit(1);
    }
    let permille = |n: usize| n as f64 * 1000.0 / stats.deaths as f64;
    let rate = stats.violations as f64 / stats.deaths as f64;
    println!(
        "时间线 {timelines} 条，阵亡 {}，违例 {}（{:.1} ‰）",
        stats.deaths,
        stats.violations,
        permille(stats.violations)
    );
    for (kind, n) in &stats.by_signal {
        println!("  信号 {kind}：{n}");
    }
    for (bucket, (n, bad)) in &stats.by_bucket {
        println!("  {bucket}：阵亡 {n}，违例 {bad}");
    }
    println!(
        "  [参考，不计门槛] 助攻（非存活信号：残留技能 / 召唤物 / 持续伤害）落在估算区间内的阵亡 {}（{:.1} ‰）",
        stats.assist_in_interval,
        permille(stats.assist_in_interval)
    );
    let mut slack = stats.slack_ms.clone();
    slack.sort_by(|a, b| a.total_cmp(b));
    println!(
        "slack（区间终点到首个存活信号，{} 例）：最小 {}  p1 {}  p5 {}  中位 {}",
        slack.len(),
        percentile_secs(&slack, 0.0),
        percentile_secs(&slack, 0.01),
        percentile_secs(&slack, 0.05),
        percentile_secs(&slack, 0.5)
    );
    if rate > MAX_VIOLATION_RATE {
        eprintln!(
            "[停止] 违例率超过 {} ‰：复活常数估算偏长，P2-F2 不得落地，报告给人",
            (MAX_VIOLATION_RATE * 1000.0) as i64
        );
        std::process::exit(1);
    }
    println!(
        "违例率在 {} ‰ 以内，复活常数可用",
        (MAX_VIOLATION_RATE * 1000.0) as i64
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEATH_AT: i64 = 300_000;

    fn kill(timestamp: i64, killer_id: i64, victim_id: i64, assisting: Vec<i64>) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting,
            x: 7000,
            y: 7000,
            bounty: 300,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    fn tl(events: Vec<SlimEvent>) -> SlimTimeline {
        SlimTimeline {
            game_id: 1,
            frame_interval_ms: 60000,
            participants: vec![],
            frames: vec![],
            events,
            items: BTreeMap::new(),
            win_probability: None,
        }
    }

    /// 1 号在 5:00 阵亡，估算区间 30 秒
    fn death() -> DeadInterval {
        DeadInterval {
            participant_id: 1,
            start: DEATH_AT,
            end: (DEATH_AT + 30_000) as f64,
        }
    }

    #[test]
    fn should_not_count_assist_inside_interval_as_violation() {
        let t = tl(vec![
            kill(DEATH_AT, 6, 1, vec![]),
            kill(DEATH_AT + 20_000, 2, 7, vec![1]),
        ]);
        assert_eq!(violation(&t, &death()), None);
        assert_eq!(
            first_signal(&t, 1, DEATH_AT, death().end, |s| s == Signal::Assist),
            Some((DEATH_AT + 20_000, Signal::Assist)),
            "助攻仍单列统计"
        );
    }

    #[test]
    fn should_count_kill_more_than_10s_after_death_as_violation() {
        let late = tl(vec![
            kill(DEATH_AT, 6, 1, vec![]),
            kill(DEATH_AT + 10_001, 1, 7, vec![]),
        ]);
        assert_eq!(
            violation(&late, &death()),
            Some((DEATH_AT + 10_001, Signal::Kill))
        );
        let within_grace = tl(vec![
            kill(DEATH_AT, 6, 1, vec![]),
            kill(DEATH_AT + 10_000, 1, 7, vec![]),
        ]);
        assert_eq!(
            violation(&within_grace, &death()),
            None,
            "10 秒内的击杀在宽限内"
        );
    }

    #[test]
    fn should_count_redeath_inside_interval_as_violation() {
        let t = tl(vec![
            kill(DEATH_AT, 6, 1, vec![]),
            kill(DEATH_AT + 1, 7, 1, vec![]),
        ]);
        assert_eq!(
            violation(&t, &death()),
            Some((DEATH_AT + 1, Signal::Redeath))
        );
        let after = tl(vec![
            kill(DEATH_AT, 6, 1, vec![]),
            kill(DEATH_AT + 30_000, 7, 1, vec![]),
        ]);
        assert_eq!(
            violation(&after, &death()),
            None,
            "区间终点（开区间）之后不算"
        );
    }

    #[test]
    fn should_count_ward_more_than_1s_after_death_as_violation() {
        let t = tl(vec![
            kill(DEATH_AT, 6, 1, vec![]),
            SlimEvent::WardPlaced {
                timestamp: DEATH_AT + 1_000,
                creator_id: 1,
                ward_type: "YELLOW_TRINKET".into(),
            },
            SlimEvent::WardKill {
                timestamp: DEATH_AT + 1_500,
                killer_id: 1,
                ward_type: "YELLOW_TRINKET".into(),
            },
        ]);
        assert_eq!(
            violation(&t, &death()),
            Some((DEATH_AT + 1_500, Signal::WardKill))
        );
    }
}
