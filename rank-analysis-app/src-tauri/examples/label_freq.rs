//! P3-L1 新标签体系的大盘发放频率核对：复现规格「P3 附加：新标签体系」的频率表（3000 局 420、有时间线）。
//!
//! 口径同 `scratchpad/labels2/zzLabelFreq.eval.ts`（规格表的生成脚本）：`games.jsonl` 按 TS `parseGamesJsonl` 过滤，只取 420，
//! 按文件顺序取前 N 局有可解析 DETAILS 的；打分走 `scoring_inputs_from_summary` + `score_players_with`（hasLanes 恒真、入库基准）。
//! 频率表是为标签规则定义的，只量 P3-L1：旧标签 `Fixes::NONE`、新标签只开 `p3_l1`（P2-F2 只改卡片文本，不进评分）。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example label_freq -- <raw 目录（含 games.jsonl 与 details/）> [局数，默认 3000]
//!
//! 输出每方每个新标签的「每局人数」「出现局占比」并与规格表比较（每局人数 ±0.02、占比 ±2 个百分点），以及旧（`Fixes::NONE`）→ 新标签转移矩阵；
//! 转换须在规格「落地方式」的 12 条清单内。
//! 退出码：0 与规格表一致且转换合规；1 超差、表外标签、清单外转换或读取失败；2 用法错误

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use flate2::read::GzDecoder;
use rank_analysis_lib::lcu::api::timeline::{slim_from_raw, RawDetailsJson};
use rank_analysis_lib::match_analysis::input::SgpSummary;
use rank_analysis_lib::match_analysis::js::js_to_fixed;
use rank_analysis_lib::match_analysis::scoring::baseline::DEFAULT_SCORING_DATA;
use rank_analysis_lib::match_analysis::scoring::score::{
    score_players_with, scoring_inputs_from_summary, ScoringContext,
};
use rank_analysis_lib::match_analysis::Fixes;
use serde_json::Value;

/// TS `CORPUS_QUEUES`
const CORPUS_QUEUES: [i64; 4] = [420, 440, 450, 2400];
/// TS `MIN_DURATION_SEC`
const MIN_DURATION_SEC: i64 = 300;
const DEFAULT_GAMES: usize = 3000;
/// 每局人数容差
const PER_GAME_TOL: f64 = 0.02;
/// 出现局占比容差（百分点）
const SHARE_TOL: f64 = 2.0;

/// 规格表：（标签, 是否胜方, 每局人数, 出现局占比 %；表里写「—」的为 `None`）
const SPEC: [(&str, bool, f64, Option<f64>); 10] = [
    ("Carry", true, 0.61, Some(61.0)),
    ("碾压", true, 0.24, Some(20.0)),
    ("缚地灵", true, 0.16, Some(14.0)),
    ("正常", true, 3.99, None),
    ("甩锅", false, 1.00, Some(87.0)),
    ("尽力", false, 0.49, Some(37.0)),
    ("犯罪", false, 0.83, Some(71.0)),
    ("被爆", false, 0.57, Some(27.0)),
    ("缚地灵", false, 0.05, Some(5.0)),
    ("正常", false, 2.05, None),
];

/// P3-L1 允许的旧 → 新标签转换（旧, 新, 是否胜方）：规格「P3 附加：新标签体系 / 落地方式」的 12 条清单（用户 2026-11-29 修订）。
/// 镜像 `parity::P3_L1_TRANSITIONS`（私有，单测从源码逐条核对两者相等）；清单外的转换出现即失败
const TRANSITIONS: [(&str, &str, bool); 12] = [
    ("被连累", "甩锅", false),
    ("尽力", "碾压", true),
    ("尽力", "正常", true),
    ("尽力", "缚地灵", true),
    ("正常", "碾压", true),
    ("缚地灵", "碾压", true),
    ("被爆", "碾压", true),
    ("被爆", "正常", true),
    ("被爆", "缚地灵", true),
    ("正常", "尽力", false),
    ("被爆", "尽力", false),
    ("被爆", "缚地灵", false),
];

/// 去掉对象与 `participants[*]` 里值为 null 的键（同 `label_agreement`）
fn strip_nulls(v: &mut Value) {
    if let Value::Object(map) = v {
        map.retain(|_, x| !x.is_null());
        if let Some(Value::Array(ps)) = map.get_mut("participants") {
            for p in ps {
                if let Value::Object(pm) = p {
                    pm.retain(|_, x| !x.is_null());
                }
            }
        }
    }
}

/// TS `parseGamesJsonl`：坏行 / 缺 gameId / 重复 gameId / 非目标队列 / 不足 300 秒 / 人数 <2 的行跳过
fn parse_games_jsonl(text: &str) -> Vec<SgpSummary> {
    let mut seen: HashSet<i64> = HashSet::new();
    let mut out = Vec::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(mut v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(game_id) = v["gameId"].as_i64() else {
            continue;
        };
        strip_nulls(&mut v);
        let Ok(g) = serde_json::from_value::<SgpSummary>(v) else {
            continue;
        };
        if seen.contains(&game_id)
            || !CORPUS_QUEUES.contains(&g.queue_id)
            || g.game_duration < MIN_DURATION_SEC
            || g.participants.len() < 2
        {
            continue;
        }
        seen.insert(game_id);
        out.push(g);
    }
    out
}

fn read_details(path: &Path) -> Option<RawDetailsJson> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    GzDecoder::new(file).read_to_string(&mut text).ok()?;
    let mut v: Value = serde_json::from_str(&text).ok()?;
    // TS `d = d.json ?? d`
    let inner = if v.get("json").is_some() {
        v["json"].take()
    } else {
        v
    };
    serde_json::from_value(inner).ok()
}

/// 频率统计：每个（是否胜方, 标签）的总人数与出现局数
#[derive(Debug, Default, Clone, PartialEq)]
struct Freq {
    games: usize,
    people: BTreeMap<(bool, String), usize>,
    games_with: BTreeMap<(bool, String), usize>,
}

impl Freq {
    /// 记一局：每名玩家的（是否胜方, 新标签）
    fn add_game(&mut self, labels: &[(bool, &str)]) {
        self.games += 1;
        let mut here: HashSet<(bool, String)> = HashSet::new();
        for (win, label) in labels {
            let key = (*win, (*label).to_string());
            *self.people.entry(key.clone()).or_insert(0) += 1;
            here.insert(key);
        }
        for key in here {
            *self.games_with.entry(key).or_insert(0) += 1;
        }
    }

    fn per_game(&self, win: bool, label: &str) -> f64 {
        let n = self
            .people
            .get(&(win, label.to_string()))
            .copied()
            .unwrap_or(0);
        n as f64 / self.games.max(1) as f64
    }

    fn share(&self, win: bool, label: &str) -> f64 {
        let n = self
            .games_with
            .get(&(win, label.to_string()))
            .copied()
            .unwrap_or(0);
        100.0 * n as f64 / self.games.max(1) as f64
    }

    /// 与规格表比较；返回超差 / 表外标签的描述（为空即一致）
    fn check_against_spec(&self) -> Vec<String> {
        let mut bad = Vec::new();
        for (label, win, per_game, share) in SPEC {
            let got = self.per_game(win, label);
            if (got - per_game).abs() > PER_GAME_TOL {
                bad.push(format!(
                    "{} {label} 每局 {} 人，规格 {per_game}",
                    side(win),
                    js_to_fixed(got, 2)
                ));
            }
            if let Some(s) = share {
                let got = self.share(win, label);
                if (got - s).abs() > SHARE_TOL {
                    bad.push(format!(
                        "{} {label} 出现局 {}%，规格 {s}%",
                        side(win),
                        js_to_fixed(got, 0)
                    ));
                }
            }
        }
        for (win, label) in self.people.keys() {
            if !SPEC
                .iter()
                .any(|(l, w, _, _)| *l == label.as_str() && w == win)
            {
                bad.push(format!("{} 出现规格表外的标签 {label}", side(*win)));
            }
        }
        bad
    }
}

/// 转移计数里旧 ≠ 新且不在 [`TRANSITIONS`] 清单内的转换描述（为空即全部合规）
fn transition_violations(transitions: &HashMap<(String, String, bool), usize>) -> Vec<String> {
    let mut bad: Vec<String> = transitions
        .iter()
        .filter(|((o, n, win), _)| o != n && !TRANSITIONS.contains(&(o.as_str(), n.as_str(), *win)))
        .map(|((o, n, win), count)| {
            format!("{} {o} → {n} 不在规格转换清单内（{count} 人）", side(*win))
        })
        .collect();
    bad.sort();
    bad
}

fn side(win: bool) -> &'static str {
    if win {
        "胜方"
    } else {
        "败方"
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = args.first().map(Path::new) else {
        eprintln!("用法：label_freq <raw 目录> [局数]");
        std::process::exit(2);
    };
    let limit = args
        .get(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(DEFAULT_GAMES);
    std::process::exit(run(dir, limit));
}

fn run(dir: &Path, limit: usize) -> i32 {
    let text = match std::fs::read_to_string(dir.join("games.jsonl")) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读 games.jsonl 失败: {e}");
            return 1;
        }
    };
    let games: Vec<SgpSummary> = parse_games_jsonl(&text)
        .into_iter()
        .filter(|g| g.queue_id == 420)
        .collect();
    let details_dir = dir.join("details");
    let ctx = ScoringContext {
        queue_id: 420,
        has_lanes: true,
    };
    // 只开 P3-L1：频率表量的是标签规则（规格表即按此口径重算）
    let new_fixes = Fixes {
        p3_l1: true,
        ..Fixes::NONE
    };
    let mut freq = Freq::default();
    let mut transitions: HashMap<(String, String, bool), usize> = HashMap::new();
    for g in &games {
        if freq.games >= limit {
            break;
        }
        let path = details_dir.join(format!("{}.json.gz", g.game_id));
        if !path.exists() {
            continue;
        }
        let Some(raw) = read_details(&path) else {
            continue;
        };
        let slim = slim_from_raw(raw, &HashMap::new());
        let s = scoring_inputs_from_summary(g, Some(&slim));
        let old = score_players_with(&s.inputs, ctx, &DEFAULT_SCORING_DATA, Fixes::NONE);
        let new = score_players_with(&s.inputs, ctx, &DEFAULT_SCORING_DATA, new_fixes);
        let labels: Vec<(bool, &str)> = s
            .inputs
            .iter()
            .zip(&new)
            .map(|(p, sc)| (p.win, sc.label.as_str()))
            .collect();
        freq.add_game(&labels);
        for ((p, o), n) in s.inputs.iter().zip(&old).zip(&new) {
            let key = (
                o.label.as_str().to_string(),
                n.label.as_str().to_string(),
                p.win,
            );
            *transitions.entry(key).or_insert(0) += 1;
        }
    }

    println!(
        "大盘 {} 局（420，有时间线）——每局每方平均人数 / 至少 1 人的局占比",
        freq.games
    );
    for win in [true, false] {
        println!("{}：", side(win));
        for (label, w, spec_n, spec_share) in SPEC.iter().filter(|(_, w, _, _)| *w == win) {
            let share = spec_share.map_or_else(|| "—".to_string(), |s| format!("{s}%"));
            println!(
                "  {label}  每局 {} 人（规格 {spec_n}），{}% 的局有（规格 {share}）",
                js_to_fixed(freq.per_game(*w, label), 2),
                js_to_fixed(freq.share(*w, label), 0)
            );
        }
    }
    let mut rows: Vec<(&(String, String, bool), &usize)> =
        transitions.iter().filter(|((o, n, _), _)| o != n).collect();
    rows.sort();
    println!("旧 → 新标签转移（人数）：");
    for ((o, n, win), count) in rows {
        let listed = TRANSITIONS.contains(&(o.as_str(), n.as_str(), *win));
        println!(
            "  {} {o} → {n}：{count}{}",
            side(*win),
            if listed { "" } else { "（规格清单外）" }
        );
    }

    if freq.games < limit {
        eprintln!("[失败] 只凑到 {} 局（要 {limit}）", freq.games);
        return 1;
    }
    let mut bad = freq.check_against_spec();
    bad.extend(transition_violations(&transitions));
    if bad.is_empty() {
        println!("与规格频率表一致（每局人数 ±{PER_GAME_TOL}，占比 ±{SHARE_TOL} 个百分点），转换全在规格清单内");
        0
    } else {
        for b in &bad {
            eprintln!("[失败] {b}");
        }
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_count_people_per_game_and_games_with_label() {
        let mut f = Freq::default();
        f.add_game(&[
            (true, "Carry"),
            (true, "正常"),
            (false, "甩锅"),
            (false, "甩锅"),
        ]);
        f.add_game(&[(true, "正常"), (false, "犯罪")]);
        assert_eq!(f.games, 2);
        assert_eq!(f.per_game(false, "甩锅"), 1.0);
        assert_eq!(f.share(false, "甩锅"), 50.0);
        assert_eq!(f.per_game(true, "正常"), 1.0);
        assert_eq!(f.share(true, "正常"), 100.0);
    }

    #[test]
    fn should_flag_off_spec_counts_and_unknown_labels() {
        let mut f = Freq::default();
        f.add_game(&[(true, "尽力"), (false, "被连累")]);
        let bad = f.check_against_spec();
        assert!(
            bad.iter()
                .any(|b| b.contains("胜方 出现规格表外的标签 尽力")),
            "{bad:?}"
        );
        assert!(
            bad.iter()
                .any(|b| b.contains("败方 出现规格表外的标签 被连累")),
            "{bad:?}"
        );
        assert!(bad.iter().any(|b| b.contains("胜方 Carry 每局")), "{bad:?}");
    }

    #[test]
    fn should_flag_transitions_outside_whitelist() {
        let mut t: HashMap<(String, String, bool), usize> = HashMap::new();
        t.insert(("被连累".into(), "甩锅".into(), false), 5);
        t.insert(("正常".into(), "正常".into(), true), 9);
        assert!(transition_violations(&t).is_empty());
        t.insert(("缚地灵".into(), "尽力".into(), false), 1);
        t.insert(("犯罪".into(), "缚地灵".into(), false), 2);
        let bad = transition_violations(&t);
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(
            bad.iter().any(|b| b.contains("败方 缚地灵 → 尽力")),
            "{bad:?}"
        );
        assert!(
            bad.iter().any(|b| b.contains("败方 犯罪 → 缚地灵")),
            "{bad:?}"
        );
    }

    #[test]
    fn should_mirror_parity_transition_whitelist() {
        // `parity::P3_L1_TRANSITIONS` 是私有常量，从源码里抽出逐条比较
        let src = include_str!("../src/match_analysis/parity.rs");
        let start = src
            .find("const P3_L1_TRANSITIONS")
            .expect("parity.rs 里找不到 P3_L1_TRANSITIONS");
        let decl = &src[start..];
        let body =
            &decl[decl.find("= [").expect("缺数组起始") + 3..decl.find("];").expect("缺数组结束")];
        let parsed: Vec<(String, String, bool)> = body
            .split('(')
            .skip(1)
            .map(|t| {
                let t = &t[..t.find(')').expect("元组未闭合")];
                let parts: Vec<&str> = t.split(',').map(str::trim).collect();
                assert_eq!(parts.len(), 3, "{t}");
                (
                    parts[0].trim_matches('"').to_string(),
                    parts[1].trim_matches('"').to_string(),
                    parts[2].parse().expect("胜负不是 bool"),
                )
            })
            .collect();
        let mine: Vec<(String, String, bool)> = TRANSITIONS
            .iter()
            .map(|(o, n, w)| ((*o).to_string(), (*n).to_string(), *w))
            .collect();
        assert_eq!(parsed, mine);
    }
}
