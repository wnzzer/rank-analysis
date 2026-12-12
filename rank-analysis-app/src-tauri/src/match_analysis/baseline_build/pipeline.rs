//! # 基准库、阈值与合理性检查（TS `scripts/baseline/pipeline.ts` 的 `buildBaseline` / `scoreCorpus` / `buildThresholds` 与 `sanity.eval.ts`）
//!
//! 逐局打分（[`score_pass`]，阈值库为空，同 TS `scoreCorpus`）只跑一遍，同时喂给阈值累加器 [`ThresholdAcc`] 与合理性检查 [`SanityAcc`]；
//! build 在写文件前用 [`gate_errors`] 把关（规格「出错处理」）

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Value};

use super::aggregate::{
    baseline_sample_keys, pearson, r4_deciles, sample_values, threshold_sample_keys, Accumulator,
    MIN_N,
};
use super::corpus::CorpusGame;
use crate::match_analysis::js::js_to_fixed;
use crate::match_analysis::scoring::baseline::{
    position_key, Baseline, ScoringData, ThresholdCell, Thresholds,
};
use crate::match_analysis::scoring::score::{score_players_with, PlayerScore, PlayerScoringInput};
use crate::match_analysis::scoring::sub_scores::{SubScoreKey, SUB_SCORE_KEYS};
use crate::match_analysis::LabelMode;

/// `meta.note`（TS `NOTE`）
pub const NOTE: &str =
    "雪球采样（从种子玩家 BFS），近似种子附近分段，非全服大盘；建议每个大版本重采";
/// 胜负均分差门槛（TS `MIN_GAP`）
pub const MIN_GAP: f64 = 0.3;
/// 硬失败所需样本数（TS `MIN_N`）
pub const MIN_GATED_N: usize = 200;
/// 硬门槛只覆盖排位（TS `GATED_QUEUES`）
pub const GATED_QUEUES: [i64; 2] = [420, 440];

/// `16.22.836.1077` → `16.22`（TS `gameVersion.split('.').slice(0, 2).join('.')`）
pub fn major_minor(version: &str) -> String {
    version.split('.').take(2).collect::<Vec<_>>().join(".")
}

/// 构建基准库（TS `buildBaseline`）：有时间线的局用时间线口径输入，否则用终局口径
pub fn build_baseline(corpus: &[CorpusGame], built_at: &str) -> Baseline {
    let mut acc = Accumulator::default();
    let mut per_queue: BTreeMap<i64, u64> = BTreeMap::new();
    let mut versions: BTreeSet<String> = BTreeSet::new();
    let mut details_games = 0u64;
    for c in corpus {
        *per_queue.entry(c.queue_id).or_insert(0) += 1;
        versions.insert(major_minor(&c.game_version));
        if c.tl.is_some() {
            details_games += 1;
        }
        for p in c.tl.as_ref().unwrap_or(&c.end) {
            let pos = position_key(p.position, c.ctx.has_lanes);
            acc.add_sample(
                &baseline_sample_keys(c.queue_id, pos, p.champion_id),
                &sample_values(p),
            );
        }
    }
    Baseline {
        meta: json!({
            "builtAt": built_at,
            "versions": versions,
            "sampleGames": corpus.len(),
            "detailsGames": details_games,
            "perQueue": per_queue,
            "note": NOTE,
        }),
        cells: acc.finalize(MIN_N),
    }
}

/// 逐局打分（TS `scoreCorpus`，阈值库为空）：先终局口径全部局、再时间线口径有时间线的局，顺序同 TS；
/// 每局回调 `visit(局, 输入, 分数, 是否时间线口径)`
pub fn score_pass(
    corpus: &[CorpusGame],
    baseline: &Baseline,
    labels: LabelMode,
    mut visit: impl FnMut(&CorpusGame, &[PlayerScoringInput], &[PlayerScore], bool),
) {
    let data = ScoringData {
        baseline: baseline.clone(),
        thresholds: Thresholds::default(),
    };
    for with_timeline in [false, true] {
        for c in corpus {
            let inputs = if with_timeline {
                match &c.tl {
                    Some(t) => t,
                    None => continue,
                }
            } else {
                &c.end
            };
            let scores = score_players_with(inputs, c.ctx, &data, labels);
            visit(c, inputs, &scores, with_timeline);
        }
    }
}

/// 一个阈值桶：总分与 7 个分项的分数列表（分项下标同 [`SUB_SCORE_KEYS`]）
#[derive(Debug, Default)]
struct Bucket {
    total: Vec<f64>,
    sub: [Vec<f64>; 7],
}

/// 阈值累加（TS `buildThresholds` 的 `buckets`）
#[derive(Debug, Default)]
pub struct ThresholdAcc {
    buckets: HashMap<String, Bucket>,
}

impl ThresholdAcc {
    /// 计入一局的分数：每人计入「队列×位置×模式」「队列×*×模式」「*×*×模式」三个桶（去重）；分项为 `None` 的不计
    pub fn add_game(
        &mut self,
        c: &CorpusGame,
        inputs: &[PlayerScoringInput],
        scores: &[PlayerScore],
        with_timeline: bool,
    ) {
        for (p, s) in inputs.iter().zip(scores) {
            let pos = position_key(p.position, c.ctx.has_lanes);
            for key in threshold_sample_keys(c.queue_id, pos, with_timeline) {
                let b = self.buckets.entry(key).or_default();
                b.total.push(s.total);
                for (list, k) in b.sub.iter_mut().zip(SUB_SCORE_KEYS) {
                    if let Some(v) = s.sub.get(k) {
                        list.push(v);
                    }
                }
            }
        }
    }

    /// 产出阈值库：样本 < 50 的桶与分项都不收录；十分位逐个 toFixed(4)
    pub fn finish(&self, sample_games: usize, built_at: &str) -> Thresholds {
        let cells = self
            .buckets
            .iter()
            .filter(|(_, b)| b.total.len() as u64 >= MIN_N)
            .map(|(key, b)| {
                let sub = SUB_SCORE_KEYS
                    .iter()
                    .zip(&b.sub)
                    .filter(|(_, l)| l.len() as u64 >= MIN_N)
                    .map(|(k, l)| (k.as_str().to_string(), r4_deciles(l)))
                    .collect();
                (
                    key.clone(),
                    ThresholdCell {
                        n: b.total.len() as f64,
                        total: r4_deciles(&b.total),
                        sub,
                    },
                )
            })
            .collect();
        Thresholds {
            meta: json!({ "builtAt": built_at, "sampleGames": sample_games }),
            cells,
        }
    }
}

/// 合理性检查的一个格子：胜负、总分，分项按首次出现顺序（TS `Map` 插入序，决定告警行顺序）
#[derive(Debug, Default)]
struct SanityCell {
    win: Vec<bool>,
    total: Vec<f64>,
    sub: Vec<(SubScoreKey, Vec<f64>, Vec<f64>)>,
}

/// 一个模式下的格子（插入序 + 索引）
#[derive(Debug, Default)]
struct ModeCells {
    index: HashMap<String, usize>,
    cells: Vec<(String, SanityCell)>,
}

/// 合理性检查累加（TS `sanity.eval.ts`）；下标 0 = 终局口径，1 = 时间线口径
#[derive(Debug, Default)]
pub struct SanityAcc {
    modes: [ModeCells; 2],
}

impl SanityAcc {
    /// 计入一局：格子键 `<queueId>|<位置键>|tl|notl`（队列取原始 queueId）
    pub fn add_game(
        &mut self,
        c: &CorpusGame,
        inputs: &[PlayerScoringInput],
        scores: &[PlayerScore],
        with_timeline: bool,
    ) {
        let mode = &mut self.modes[usize::from(with_timeline)];
        for (p, s) in inputs.iter().zip(scores) {
            let key = format!(
                "{}|{}|{}",
                c.queue_id,
                position_key(p.position, c.ctx.has_lanes),
                if with_timeline { "tl" } else { "notl" }
            );
            let i = match mode.index.get(&key) {
                Some(&i) => i,
                None => {
                    mode.cells.push((key.clone(), SanityCell::default()));
                    mode.index.insert(key, mode.cells.len() - 1);
                    mode.cells.len() - 1
                }
            };
            let cell = &mut mode.cells[i].1;
            cell.win.push(p.win);
            cell.total.push(s.total);
            let w = if p.win { 1.0 } else { 0.0 };
            for k in SUB_SCORE_KEYS {
                let Some(v) = s.sub.get(k) else { continue };
                match cell.sub.iter_mut().find(|(kk, _, _)| *kk == k) {
                    Some((_, xs, ys)) => {
                        xs.push(v);
                        ys.push(w);
                    }
                    None => cell.sub.push((k, vec![v], vec![w])),
                }
            }
        }
    }

    /// 出报告：每个模式内按键排序（TS `localeCompare`；本批键与字节序同序，R₀ 逐字节核对）
    pub fn finish(&self) -> SanityReport {
        let mut rep = SanityReport {
            rows: vec![
                "| 格子 | n | 胜方均分 | 败方均分 | 差 | 结论 |".to_string(),
                "|---|---|---|---|---|---|".to_string(),
            ],
            warnings: Vec::new(),
            failures: Vec::new(),
        };
        for mode in &self.modes {
            let mut cells: Vec<&(String, SanityCell)> = mode.cells.iter().collect();
            cells.sort_by(|a, b| a.0.cmp(&b.0));
            for (key, c) in cells {
                let w = mean_where(c, true);
                let l = mean_where(c, false);
                let gap = w - l;
                let ok = gap > MIN_GAP;
                let n = c.total.len();
                let gated = key
                    .split('|')
                    .next()
                    .and_then(|q| q.parse::<i64>().ok())
                    .is_some_and(|q| GATED_QUEUES.contains(&q));
                let verdict = if ok {
                    "PASS"
                } else if n < MIN_GATED_N {
                    "样本少"
                } else if gated {
                    "FAIL"
                } else {
                    "⚠️ 告警（非排位，不阻断）"
                };
                rep.rows.push(format!(
                    "| {key} | {n} | {} | {} | {} | {verdict} |",
                    js_to_fixed(w, 2),
                    js_to_fixed(l, 2),
                    js_to_fixed(gap, 3)
                ));
                if !ok && n >= MIN_GATED_N && gated {
                    rep.failures
                        .push(format!("{key} gap={}", js_to_fixed(gap, 3)));
                }
                for (k, xs, ys) in &c.sub {
                    let r = pearson(xs, ys);
                    if r < 0.0 {
                        rep.warnings.push(format!(
                            "- {key} 分项 {} 与胜负负相关 r={}（回看指标定义）",
                            k.as_str(),
                            js_to_fixed(r, 3)
                        ));
                    }
                }
            }
        }
        rep
    }
}

/// 胜方（`won`）或败方的均分；没有样本时为 NaN（TS `mean([])`）
fn mean_where(c: &SanityCell, won: bool) -> f64 {
    let (sum, n) = c
        .total
        .iter()
        .zip(&c.win)
        .filter(|(_, w)| **w == won)
        .fold((0.0, 0usize), |(s, n), (t, _)| (s + t, n + 1));
    sum / n as f64
}

/// 合理性检查结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanityReport {
    /// 表头两行 + 每格一行
    pub rows: Vec<String>,
    /// 反向分项告警（只告警不失败）
    pub warnings: Vec<String>,
    /// 排位、n ≥ 200、差 ≤ 0.3 的格子
    pub failures: Vec<String>,
}

impl SanityReport {
    /// `sanity.md` 正文（与 TS 逐字一致，无末尾换行）
    pub fn markdown(&self) -> String {
        let mut lines = vec!["# 评分合理性检查".to_string(), String::new()];
        lines.extend(self.rows.iter().cloned());
        lines.push(String::new());
        lines.push("## 反向分项告警".to_string());
        if self.warnings.is_empty() {
            lines.push("（无）".to_string());
        } else {
            lines.extend(self.warnings.iter().cloned());
        }
        lines.join("\n")
    }

    /// 没有硬失败
    pub fn passed(&self) -> bool {
        self.failures.is_empty()
    }
}

/// 一次构建的全部产物
#[derive(Debug, Clone)]
pub struct BuildOutput {
    pub baseline: Baseline,
    pub thresholds: Thresholds,
    pub sanity: SanityReport,
}

impl BuildOutput {
    /// 同 TS build 的摘要行（不含耗时）
    pub fn summary_line(&self) -> String {
        let m = &self.baseline.meta;
        let versions: Vec<&str> = m["versions"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        format!(
            "语料 {} 局（DETAILS {}），perQueue {}，版本 {}；基准格 {}，阈值格 {}",
            m["sampleGames"],
            m["detailsGames"],
            m["perQueue"],
            versions.join(","),
            self.baseline.cells.len(),
            self.thresholds.cells.len()
        )
    }
}

/// 基准 → 一遍打分 → 阈值 + 合理性检查
pub fn build_all(corpus: &[CorpusGame], labels: LabelMode, built_at: &str) -> BuildOutput {
    let baseline = build_baseline(corpus, built_at);
    let mut th = ThresholdAcc::default();
    let mut sa = SanityAcc::default();
    score_pass(corpus, &baseline, labels, |c, i, s, tl| {
        th.add_game(c, i, s, tl);
        sa.add_game(c, i, s, tl);
    });
    BuildOutput {
        thresholds: th.finish(corpus.len(), built_at),
        sanity: sa.finish(),
        baseline,
    }
}

/// 写文件前的闸门（规格「出错处理」）：基准格子数为 0、阈值缺 `*|*|tl` / `*|*|notl`、合理性检查不通过；为空即可写
pub fn gate_errors(out: &BuildOutput) -> Vec<String> {
    let mut e = Vec::new();
    if out.baseline.cells.is_empty() {
        e.push("基准格子数为 0".to_string());
    }
    for k in ["*|*|tl", "*|*|notl"] {
        if !out.thresholds.cells.contains_key(k) {
            e.push(format!("阈值缺 {k}"));
        }
    }
    e.extend(
        out.sanity
            .failures
            .iter()
            .map(|f| format!("合理性检查不通过：{f}")),
    );
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::baseline_build::test_helpers::{player, ten_player_game};
    use crate::match_analysis::position::TeamPosition;
    use crate::match_analysis::scoring::labels::{Mitigation, VerdictLabel};
    use crate::match_analysis::scoring::sub_scores::SubScores;
    use serde_json::json;

    #[test]
    fn should_dedupe_sample_keys_for_laneless_queue_and_fill_meta() {
        let corpus: Vec<CorpusGame> = (0..60)
            .map(|_| ten_player_game(450, false, 400.0))
            .collect();
        let b = build_baseline(&corpus, "t");
        assert_eq!(b.cells["450|*|1"].n, 60.0);
        assert_eq!(
            b.cells["450|*|*"].n, 600.0,
            "无分路时位置格与队列格同键，只计一次"
        );
        assert_eq!(b.cells["450|*|*"].metrics["gpm"].mean, 405.5);
        assert_eq!(
            b.meta,
            json!({
                "builtAt": "t", "versions": ["16.22"], "sampleGames": 60, "detailsGames": 0,
                "perQueue": { "450": 60 }, "note": NOTE,
            })
        );
    }

    #[test]
    fn should_drop_cells_below_min_samples() {
        // 每局 10 人：4 局 = 40 人 < 50，全部丢弃；5 局 = 50 人，只留队列格，英雄格（n = 5）仍丢弃
        let make = |games: usize| -> Vec<CorpusGame> {
            (0..games)
                .map(|_| ten_player_game(450, false, 400.0))
                .collect()
        };
        assert!(build_baseline(&make(4), "t").cells.is_empty());
        let b = build_baseline(&make(5), "t");
        assert_eq!(b.cells.keys().collect::<Vec<_>>(), vec!["450|*|*"]);
        assert_eq!(b.cells["450|*|*"].n, 50.0);
    }

    #[test]
    fn should_sort_versions_as_strings_like_js() {
        let mut a = ten_player_game(420, true, 400.0);
        a.game_version = "16.10.1".into();
        let mut b = ten_player_game(420, true, 400.0);
        b.game_version = "16.2.1".into();
        let meta = build_baseline(&[a, b], "t").meta;
        assert_eq!(meta["versions"], json!(["16.10", "16.2"]));
        assert_eq!(major_minor(""), "");
    }

    #[test]
    fn should_build_thresholds_per_position_and_gate_missing_timeline_cell() {
        let corpus: Vec<CorpusGame> = (0..60)
            .map(|i| ten_player_game(420, true, 400.0 + f64::from(i) * 3.0))
            .collect();
        let out = build_all(&corpus, LabelMode::Legacy, "t");
        let mut keys: Vec<&str> = out.thresholds.cells.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "*|*|notl",
                "420|*|notl",
                "420|BOTTOM|notl",
                "420|JUNGLE|notl",
                "420|MIDDLE|notl",
                "420|TOP|notl",
                "420|UTILITY|notl"
            ]
        );
        assert_eq!(out.thresholds.cells["420|TOP|notl"].n, 120.0);
        assert_eq!(out.thresholds.cells["420|*|notl"].n, 600.0);
        let d = &out.thresholds.cells["*|*|notl"].total;
        assert_eq!(d.len(), 9);
        assert!(d.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(
            out.thresholds.meta,
            json!({ "builtAt": "t", "sampleGames": 60 })
        );
        // 每个位置格 n = 120 < 200：合理性检查只出「样本少」，闸门只拦缺 tl 阈值格
        assert_eq!(gate_errors(&out), vec!["阈值缺 *|*|tl".to_string()]);
    }

    #[test]
    fn should_gate_empty_corpus() {
        let out = build_all(&[], LabelMode::Legacy, "t");
        assert_eq!(
            gate_errors(&out),
            vec![
                "基准格子数为 0".to_string(),
                "阈值缺 *|*|tl".to_string(),
                "阈值缺 *|*|notl".to_string()
            ]
        );
    }

    fn score(pid: i64, total: f64, lane: Option<f64>) -> PlayerScore {
        PlayerScore {
            participant_id: pid,
            total,
            band: String::new(),
            sub: SubScores {
                lane,
                ..SubScores::default()
            },
            contributions: SubScores::default(),
            mitigation: Mitigation::default(),
            label: VerdictLabel::Normal,
            deaths: None,
        }
    }

    /// 喂 `games` 局两人对（胜方总分 `win_total`、败方 0）；`lane` 时给分项 lane = −总分（与胜负负相关）
    fn feed(
        acc: &mut SanityAcc,
        queue_id: i64,
        pos: TeamPosition,
        games: usize,
        win_total: f64,
        lane: bool,
        tl: bool,
    ) {
        let mut c = ten_player_game(queue_id, pos != TeamPosition::Unknown, 0.0);
        c.end.clear();
        let inputs = vec![player(1, true, pos, 1, 0.0), player(6, false, pos, 6, 0.0)];
        let lane_of = |t: f64| lane.then_some(-t);
        let scores = vec![
            score(1, win_total, lane_of(win_total)),
            score(6, 0.0, lane_of(0.0)),
        ];
        for _ in 0..games {
            acc.add_game(&c, &inputs, &scores, tl);
        }
    }

    /// 分项规则：`None` 不计；分项自己样本 < 50 就丢，而桶总分 ≥ 50 时格子仍保留
    #[test]
    fn should_skip_none_subs_and_drop_short_sub_lists_but_keep_cell() {
        let pos = TeamPosition::Top;
        let c = ten_player_game(420, true, 0.0);
        let inputs = vec![player(1, true, pos, 1, 0.0), player(6, false, pos, 6, 0.0)];
        let mut win = score(1, 1.0, Some(0.5));
        let mut lose = score(6, 0.0, None);
        win.sub.growth = Some(0.2);
        lose.sub.growth = Some(0.1);
        let scores = vec![win, lose];
        let mut acc = ThresholdAcc::default();
        // 25 局 × 2 人 = 50 个总分；lane 只有胜方有值（25 < 50），growth 双方都有（50），其余分项全是 None
        for _ in 0..25 {
            acc.add_game(&c, &inputs, &scores, false);
        }
        let cell = &acc.finish(25, "t").cells["420|TOP|notl"];
        assert_eq!(cell.n, 50.0);
        assert_eq!(cell.sub.keys().collect::<Vec<_>>(), vec!["growth"]);
        // 总分只有 49 个时整格丢弃
        let mut few = ThresholdAcc::default();
        for _ in 0..24 {
            few.add_game(&c, &inputs, &scores, false);
        }
        few.add_game(&c, &inputs[..1], &scores[..1], false);
        assert!(few.finish(25, "t").cells.is_empty());
    }

    /// 文字与 TS sanity.eval 逐字一致：表头、toFixed(2/3)、结论分级、按键排序、告警行
    #[test]
    fn should_render_sanity_markdown_like_ts() {
        let mut acc = SanityAcc::default();
        feed(&mut acc, 420, TeamPosition::Top, 250, 1.0, true, false);
        feed(&mut acc, 420, TeamPosition::Jungle, 250, 0.1, false, false);
        feed(&mut acc, 450, TeamPosition::Unknown, 250, 0.1, false, false);
        feed(&mut acc, 420, TeamPosition::Middle, 5, 0.1, false, true);
        let rep = acc.finish();
        let want = [
            "# 评分合理性检查",
            "",
            "| 格子 | n | 胜方均分 | 败方均分 | 差 | 结论 |",
            "|---|---|---|---|---|---|",
            "| 420|JUNGLE|notl | 500 | 0.10 | 0.00 | 0.100 | FAIL |",
            "| 420|TOP|notl | 500 | 1.00 | 0.00 | 1.000 | PASS |",
            "| 450|*|notl | 500 | 0.10 | 0.00 | 0.100 | ⚠️ 告警（非排位，不阻断） |",
            "| 420|MIDDLE|tl | 10 | 0.10 | 0.00 | 0.100 | 样本少 |",
            "",
            "## 反向分项告警",
            "- 420|TOP|notl 分项 lane 与胜负负相关 r=-1.000（回看指标定义）",
        ]
        .join("\n");
        assert_eq!(rep.markdown(), want);
        assert_eq!(rep.failures, vec!["420|JUNGLE|notl gap=0.100".to_string()]);
        assert!(!rep.passed());
    }

    #[test]
    fn should_render_nan_means_and_empty_warnings() {
        let mut acc = SanityAcc::default();
        let c = ten_player_game(420, true, 0.0);
        acc.add_game(
            &c,
            &[player(6, false, TeamPosition::Top, 6, 0.0)],
            &[score(6, -0.5, None)],
            false,
        );
        let rep = acc.finish();
        assert!(rep
            .markdown()
            .contains("| 420|TOP|notl | 1 | NaN | -0.50 | NaN | 样本少 |"));
        assert!(rep.markdown().ends_with("## 反向分项告警\n（无）"));
        assert!(rep.passed());
    }
}
