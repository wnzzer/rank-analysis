//! # 标签分布与 P3-L1 频率核对（TS `scripts/baseline/distribution.eval.ts` + 原 `examples/label_freq`）
//!
//! - [`label_distribution`]：420 语料分有 / 无时间线统计各标签人数、败方下路与败方 KDA ≥ 3 的标签分布（JSON 形状同 TS `res`）
//! - [`label_freq`]：P3-L1 大盘发放频率，对规格「P3 附加：新标签体系」的频率表做容差比对，并检查旧 → 新标签转移都在
//!   [`P3_L1_TRANSITIONS`] 白名单内（口径同原 `label_freq`：420、有时间线、ts-compat 输入；旧标签 `Fixes::NONE`、新标签只开 `p3_l1`）

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::corpus::CorpusGame;
use crate::match_analysis::js::js_to_fixed;
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::scoring::baseline::ScoringData;
use crate::match_analysis::scoring::labels::P3_L1_TRANSITIONS;
use crate::match_analysis::scoring::score::score_players_with;
use crate::match_analysis::Fixes;

/// 标签分布（TS `distribution.eval.ts` 的 `res`）：只看 420；`notl` 用终局口径全部局，`tl` 用有时间线的局
pub fn label_distribution(corpus: &[CorpusGame], data: &ScoringData, fixes: Fixes) -> Value {
    let mut res = Map::new();
    for (mode, with_timeline) in [("notl", false), ("tl", true)] {
        let mut all: BTreeMap<String, u64> = BTreeMap::new();
        let mut lose_bottom: BTreeMap<String, u64> = BTreeMap::new();
        let mut lose_kda3: BTreeMap<String, u64> = BTreeMap::new();
        let (mut n, mut n_lb, mut n_k, mut games) = (0u64, 0u64, 0u64, 0u64);
        for c in corpus.iter().filter(|c| c.queue_id == 420) {
            let inputs = if with_timeline {
                match &c.tl {
                    Some(t) => t,
                    None => continue,
                }
            } else {
                &c.end
            };
            games += 1;
            let scores = score_players_with(inputs, c.ctx, data, fixes);
            for (p, s) in inputs.iter().zip(&scores) {
                let (k, d, a) = c
                    .kda
                    .iter()
                    .find(|x| x.0 == p.participant_id)
                    .map_or((0, 0, 0), |x| (x.1, x.2, x.3));
                let kda = (k + a) as f64 / d.max(1) as f64;
                let label = s.label.as_str().to_string();
                n += 1;
                *all.entry(label.clone()).or_insert(0) += 1;
                if !p.win && p.position == TeamPosition::Bottom {
                    n_lb += 1;
                    *lose_bottom.entry(label.clone()).or_insert(0) += 1;
                }
                if !p.win && kda >= 3.0 {
                    n_k += 1;
                    *lose_kda3.entry(label).or_insert(0) += 1;
                }
            }
        }
        res.insert(
            mode.to_string(),
            json!({
                "games": games, "n": n, "all": all, "nLB": n_lb,
                "loseBottom": lose_bottom, "nK": n_k, "loseKda3": lose_kda3,
            }),
        );
    }
    Value::Object(res)
}

/// 频率核对默认局数
pub const DEFAULT_FREQ_GAMES: usize = 3000;
/// 每局人数容差
pub const PER_GAME_TOL: f64 = 0.02;
/// 出现局占比容差（百分点）
pub const SHARE_TOL: f64 = 2.0;

/// 规格表：（标签, 是否胜方, 每局人数, 出现局占比 %；表里写「—」的为 `None`）
pub const FREQ_SPEC: [(&str, bool, f64, Option<f64>); 10] = [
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

pub fn side(win: bool) -> &'static str {
    if win {
        "胜方"
    } else {
        "败方"
    }
}

/// 频率统计：每个（是否胜方, 标签）的总人数与出现局数
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Freq {
    pub games: usize,
    pub people: BTreeMap<(bool, String), usize>,
    pub games_with: BTreeMap<(bool, String), usize>,
}

impl Freq {
    /// 记一局：每名玩家的（是否胜方, 新标签）
    pub fn add_game(&mut self, labels: &[(bool, &str)]) {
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

    pub fn per_game(&self, win: bool, label: &str) -> f64 {
        let n = self
            .people
            .get(&(win, label.to_string()))
            .copied()
            .unwrap_or(0);
        n as f64 / self.games.max(1) as f64
    }

    pub fn share(&self, win: bool, label: &str) -> f64 {
        let n = self
            .games_with
            .get(&(win, label.to_string()))
            .copied()
            .unwrap_or(0);
        100.0 * n as f64 / self.games.max(1) as f64
    }

    /// 与规格表比较；返回超差 / 表外标签的描述（为空即一致）
    pub fn check_against_spec(&self) -> Vec<String> {
        let mut bad = Vec::new();
        for (label, win, per_game, share) in FREQ_SPEC {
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
            if !FREQ_SPEC
                .iter()
                .any(|(l, w, _, _)| *l == label.as_str() && w == win)
            {
                bad.push(format!("{} 出现规格表外的标签 {label}", side(*win)));
            }
        }
        bad
    }
}

/// 旧 ≠ 新且不在 [`P3_L1_TRANSITIONS`] 白名单内的转换描述（为空即全部合规）
pub fn transition_violations(transitions: &HashMap<(String, String, bool), usize>) -> Vec<String> {
    let mut bad: Vec<String> = transitions
        .iter()
        .filter(|((o, n, win), _)| {
            o != n && !P3_L1_TRANSITIONS.contains(&(o.as_str(), n.as_str(), *win))
        })
        .map(|((o, n, win), count)| {
            format!("{} {o} → {n} 不在规格转换清单内（{count} 人）", side(*win))
        })
        .collect();
    bad.sort();
    bad
}

/// 一次频率核对的结果
#[derive(Debug, Default, Clone)]
pub struct FreqRun {
    pub freq: Freq,
    /// (旧标签, 新标签, 是否胜方) → 人数
    pub transitions: HashMap<(String, String, bool), usize>,
}

/// P3-L1 频率核对：`corpus` 须为 420、有时间线（调用方用 `LoadOptions { queues: [420], require_details, limit }` 读 ts-compat 语料）
pub fn label_freq(corpus: &[CorpusGame], data: &ScoringData) -> FreqRun {
    let new_fixes = Fixes {
        p3_l1: true,
        ..Fixes::NONE
    };
    let mut run = FreqRun::default();
    for c in corpus {
        let Some(inputs) = &c.tl else { continue };
        let old = score_players_with(inputs, c.ctx, data, Fixes::NONE);
        let new = score_players_with(inputs, c.ctx, data, new_fixes);
        let labels: Vec<(bool, &str)> = inputs
            .iter()
            .zip(&new)
            .map(|(p, s)| (p.win, s.label.as_str()))
            .collect();
        run.freq.add_game(&labels);
        for ((p, o), n) in inputs.iter().zip(&old).zip(&new) {
            let key = (
                o.label.as_str().to_string(),
                n.label.as_str().to_string(),
                p.win,
            );
            *run.transitions.entry(key).or_insert(0) += 1;
        }
    }
    run
}

impl FreqRun {
    /// 报告正文（同原 `label_freq` 的输出）
    pub fn render(&self) -> String {
        let f = &self.freq;
        let mut out = vec![format!(
            "大盘 {} 局（420，有时间线）——每局每方平均人数 / 至少 1 人的局占比",
            f.games
        )];
        for win in [true, false] {
            out.push(format!("{}：", side(win)));
            for (label, w, spec_n, spec_share) in FREQ_SPEC.iter().filter(|(_, w, _, _)| *w == win)
            {
                let share = spec_share.map_or_else(|| "—".to_string(), |s| format!("{s}%"));
                out.push(format!(
                    "  {label}  每局 {} 人（规格 {spec_n}），{}% 的局有（规格 {share}）",
                    js_to_fixed(f.per_game(*w, label), 2),
                    js_to_fixed(f.share(*w, label), 0)
                ));
            }
        }
        let mut rows: Vec<(&(String, String, bool), &usize)> = self
            .transitions
            .iter()
            .filter(|((o, n, _), _)| o != n)
            .collect();
        rows.sort();
        out.push("旧 → 新标签转移（人数）：".to_string());
        for ((o, n, win), count) in rows {
            let listed = P3_L1_TRANSITIONS.contains(&(o.as_str(), n.as_str(), *win));
            out.push(format!(
                "  {} {o} → {n}：{count}{}",
                side(*win),
                if listed { "" } else { "（规格清单外）" }
            ));
        }
        out.join("\n")
    }

    /// 全部问题：局数不够、超差 / 表外标签、清单外转换（为空即一致）
    pub fn problems(&self, limit: usize) -> Vec<String> {
        let mut bad = Vec::new();
        if self.freq.games < limit {
            bad.push(format!("只凑到 {} 局（要 {limit}）", self.freq.games));
        }
        bad.extend(self.freq.check_against_spec());
        bad.extend(transition_violations(&self.transitions));
        bad
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::baseline_build::test_helpers::ten_player_game;
    use crate::match_analysis::scoring::baseline::ScoringData;

    #[test]
    fn should_count_label_distribution_like_ts() {
        let mut a = ten_player_game(420, true, 400.0);
        // 败方（200 队）pid 7 打出 5/1/0 → KDA 5 ≥ 3
        a.kda[6] = (7, 5, 1, 0);
        let b = a.clone();
        let aram = ten_player_game(450, false, 400.0);
        let res = label_distribution(&[a, b, aram], &ScoringData::default(), Fixes::ALL);
        let notl = &res["notl"];
        assert_eq!(notl["games"], 2);
        assert_eq!(notl["n"], 20);
        let all_sum: u64 = notl["all"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_u64().unwrap())
            .sum();
        assert_eq!(all_sum, 20);
        // 每局败方下路（pid 9）1 人
        assert_eq!(notl["nLB"], 2);
        assert_eq!(notl["nK"], 2);
        assert_eq!(res["tl"]["games"], 0);
        assert_eq!(res["tl"]["n"], 0);
    }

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
    fn should_report_too_few_games_as_problem() {
        let run = FreqRun::default();
        let p = run.problems(3000);
        assert!(
            p.iter().any(|x| x.contains("只凑到 0 局（要 3000）")),
            "{p:?}"
        );
    }
}
