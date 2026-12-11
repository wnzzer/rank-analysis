//! # 盲评配对与揭盲（TS `blind.eval.ts` / `unblind.eval.ts` 的纯逻辑）
//!
//! 配对与 TS 完全一致（mulberry32 固定种子、分层抽样、左右翻转），只有 `pairId` 改为局序号
//! `g<序号>-<模式>`，页面与 key 不出现 gameId（计划决定 8）。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::results::ResultRow;
use crate::match_analysis::js::js_to_fixed;

/// 盲评随机种子（同 TS）
pub const BLIND_SEED: u32 = 20_261_107;
/// 揭盲通过线：新版胜率 ≥ 65%
pub const WIN_RATE_PASS: f64 = 0.65;

/// 分层抽样各层名额：单双排 6、大乱斗 2、海斗 2、其他 2（TS `STRATA`）
const STRATA_SIZES: [usize; 4] = [6, 2, 2, 2];

fn in_stratum(i: usize, q: i64) -> bool {
    match i {
        0 => q == 420,
        1 => q == 450,
        2 => q == 2400,
        _ => !matches!(q, 420 | 450 | 2400),
    }
}

/// 确定性伪随机数（TS `mulberry32`；JS 的 int32 运算与 u32 回绕逐位相同）
#[derive(Debug, Clone)]
pub struct Mulberry32 {
    state: u32,
}

impl Mulberry32 {
    pub fn new(seed: u32) -> Self {
        Mulberry32 { state: seed }
    }

    /// 下一个 [0, 1) 随机数
    pub fn next_f64(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let s = self.state;
        let mut t = (s ^ (s >> 15)).wrapping_mul(1 | s);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
}

/// 参与盲评的行：成功且第 1 轮（TS `load` 的过滤）
fn eligible(rows: &[ResultRow]) -> Vec<&ResultRow> {
    rows.iter().filter(|r| r.ok && r.run == 1).collect()
}

/// 分层抽局（TS：`new Map(a.map(r => [gameId, queueId]))` 按 gameId 升序，各层取前 n 个）
pub fn pick_games(rows: &[&ResultRow]) -> Vec<i64> {
    // 键序为首次出现、值为最后一次（JS Map 覆盖语义）；随后按 gameId 排序
    let mut games: Vec<(i64, i64)> = Vec::new();
    for r in rows {
        match games.iter_mut().find(|(g, _)| *g == r.game_id) {
            Some(e) => e.1 = r.queue_id,
            None => games.push((r.game_id, r.queue_id)),
        }
    }
    games.sort_by_key(|(g, _)| *g);
    let mut picked = Vec::new();
    for (i, n) in STRATA_SIZES.iter().enumerate() {
        picked.extend(
            games
                .iter()
                .filter(|(_, q)| in_stratum(i, *q))
                .take(*n)
                .map(|(g, _)| *g),
        );
    }
    picked
}

/// 一对盲评
#[derive(Debug, Clone)]
pub struct BlindPair<'a> {
    /// `g<局序号>-<overview|player>`
    pub pair_id: String,
    /// 只用于取局标签，不得写进页面 / key
    pub game_id: i64,
    pub mode: &'static str,
    pub left: &'a ResultRow,
    pub right: &'a ResultRow,
    /// 左边是哪个变体
    pub left_is: String,
}

/// BASE vs BEST 配对（TS `blind.eval.ts`）：抽局 → 每局整局 / 单人各一对 → 两边都有才成对 → 掷币决定左右
pub fn blind_pairs<'a>(
    base_rows: &'a [ResultRow],
    best_rows: &'a [ResultRow],
    base: &str,
    best: &str,
) -> Vec<BlindPair<'a>> {
    let a = eligible(base_rows);
    let b = eligible(best_rows);
    let mut rnd = Mulberry32::new(BLIND_SEED);
    let mut pairs = Vec::new();
    for (gi, game_id) in pick_games(&a).into_iter().enumerate() {
        for mode in ["overview", "player"] {
            // base 取第一条（`a.find`），best 取最后一条（`new Map(b.map(...))` 同键后者覆盖）
            let ra = a
                .iter()
                .copied()
                .find(|r| r.game_id == game_id && r.mode == mode);
            let rb = b
                .iter()
                .rev()
                .copied()
                .find(|r| r.game_id == game_id && r.mode == mode);
            let (Some(ra), Some(rb)) = (ra, rb) else {
                continue;
            };
            let flip = rnd.next_f64() < 0.5;
            pairs.push(BlindPair {
                pair_id: format!("g{}-{mode}", gi + 1),
                game_id,
                mode,
                left: if flip { rb } else { ra },
                right: if flip { ra } else { rb },
                left_is: if flip { best } else { base }.to_string(),
            });
        }
    }
    pairs
}

/// `blind-key.json`（TS 同形；旧 key 没有 `base`，揭盲时按 V0）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct BlindKey {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub best: String,
    pub pairs: Vec<KeyPair>,
}

/// key 里的一对
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeyPair {
    pub pair_id: String,
    pub left_is: String,
}

/// 盲评页导出的一票（`blind-result.json` 的元素）
#[derive(Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Vote {
    pub pair_id: String,
    /// `L` / `R` / `T`；未投为 null
    pub choice: Option<String>,
    pub useful: String,
    pub wrong: String,
}

/// 揭盲结果；`lines` 即 `blind-summary.md` 的各行（无结尾换行，同 TS `join('\n')`）
#[derive(Debug, Clone, PartialEq)]
pub struct UnblindReport {
    pub rate: f64,
    pub voted: usize,
    pub unknown: usize,
    pub passed: bool,
    pub lines: Vec<String>,
}

/// 揭盲（TS `unblind.eval.ts`）：胜率 = (新版胜 + 0.5 × 差不多) / 已投对数，≥ 65% 达标；
/// 不在 key 里的票跳过并计数；按模式分组的顺序为首次出现序
pub fn unblind_report(key: &BlindKey, votes: &[Vote]) -> UnblindReport {
    let base = key.base.clone().unwrap_or_else(|| "V0".to_string());
    let left_is: HashMap<&str, &str> = key
        .pairs
        .iter()
        .map(|p| (p.pair_id.as_str(), p.left_is.as_str()))
        .collect();
    let (mut score, mut voted, mut unknown) = (0.0_f64, 0usize, 0usize);
    let mut by_mode: Vec<(String, f64, usize)> = Vec::new();
    for v in votes {
        let Some(choice) = v.choice.as_deref().filter(|c| !c.is_empty()) else {
            continue;
        };
        let Some(&left) = left_is.get(v.pair_id.as_str()) else {
            unknown += 1;
            continue;
        };
        voted += 1;
        let s = if choice == "T" {
            0.5
        } else {
            let winner = if choice == "L" {
                left
            } else if left == base {
                key.best.as_str()
            } else {
                base.as_str()
            };
            if winner == key.best {
                1.0
            } else {
                0.0
            }
        };
        score += s;
        let mode = v
            .pair_id
            .split('-')
            .nth(1)
            .unwrap_or("undefined")
            .to_string();
        match by_mode.iter_mut().find(|(m, ..)| *m == mode) {
            Some(e) => {
                e.1 += s;
                e.2 += 1;
            }
            None => by_mode.push((mode, s, 1)),
        }
    }
    let rate = if voted > 0 { score / voted as f64 } else { 0.0 };
    let passed = rate >= WIN_RATE_PASS;
    let mut lines = vec![format!(
        "{} 对 {} 盲评胜率：{}%（{} 对已投）→ {}",
        key.best,
        base,
        js_to_fixed(rate * 100.0, 1),
        voted,
        if passed {
            "✅ 达标"
        } else {
            "❌ 未达标"
        }
    )];
    if unknown > 0 {
        lines.push(format!("（跳过 {unknown} 票：pairId 不在 blind-key.json）"));
    }
    for (m, s, n) in &by_mode {
        lines.push(format!(
            "- {m}: {}%（{n} 对）",
            js_to_fixed(s / *n as f64 * 100.0, 1)
        ));
    }
    lines.push(String::new());
    lines.push("标注\"写错的一句\"：".to_string());
    for v in votes.iter().filter(|v| !v.wrong.is_empty()) {
        lines.push(format!("- {}: {}", v.pair_id, v.wrong));
    }
    UnblindReport {
        rate,
        voted,
        unknown,
        passed,
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(game_id: i64, queue_id: i64, mode: &str, run: i64, ok: bool, output: &str) -> ResultRow {
        ResultRow {
            game_id,
            queue_id,
            mode: mode.into(),
            run,
            ok,
            output: Some(output.into()),
            ..Default::default()
        }
    }

    #[test]
    fn mulberry32_matches_js_reference() {
        // node：mulberry32(20261107) 的前 4 个值；mulberry32(1) 的前 2 个
        let mut r = Mulberry32::new(BLIND_SEED);
        assert_eq!(r.next_f64(), 0.5752212475053966);
        assert_eq!(r.next_f64(), 0.9473166286479682);
        assert_eq!(r.next_f64(), 0.7246167063713074);
        assert_eq!(r.next_f64(), 0.7238236565608531);
        let mut r = Mulberry32::new(1);
        assert_eq!(r.next_f64(), 0.6270739405881613);
        assert_eq!(r.next_f64(), 0.002735721180215478);
    }

    #[test]
    fn pick_games_takes_strata_in_game_id_order() {
        let rows: Vec<ResultRow> = [
            (30, 420),
            (10, 420),
            (20, 420),
            (40, 450),
            (41, 450),
            (42, 450),
            (50, 2400),
            (60, 440),
            (61, 1700),
            (62, 900),
            (11, 420),
            (12, 420),
            (13, 420),
            (14, 420),
        ]
        .iter()
        .map(|&(g, q)| row(g, q, "overview", 1, true, "x"))
        .collect();
        let refs: Vec<&ResultRow> = rows.iter().collect();
        assert_eq!(
            pick_games(&refs),
            vec![10, 11, 12, 13, 14, 20, 40, 41, 50, 60, 61]
        );
    }

    #[test]
    fn blind_pairs_are_deterministic_and_use_last_best_row() {
        let base = vec![
            row(10, 420, "overview", 1, true, "a10o"),
            row(10, 420, "player", 1, true, "a10p"),
            row(10, 420, "overview", 2, true, "a10o-r2"),
            row(12, 450, "overview", 1, true, "a12o"),
            row(12, 450, "player", 1, false, "a12p-失败"),
        ];
        let best = vec![
            row(10, 420, "overview", 1, true, "b10o-旧"),
            row(10, 420, "overview", 1, true, "b10o"),
            row(10, 420, "player", 1, true, "b10p"),
            row(12, 450, "overview", 1, true, "b12o"),
            row(12, 450, "player", 1, true, "b12p"),
        ];
        let pairs = blind_pairs(&base, &best, "V0", "S");
        // 12/player 的 base 行失败 → 不成对；随机数前三个都 ≥ 0.5 → 不翻转
        let ids: Vec<&str> = pairs.iter().map(|p| p.pair_id.as_str()).collect();
        assert_eq!(ids, ["g1-overview", "g1-player", "g2-overview"]);
        assert!(pairs.iter().all(|p| p.left_is == "V0"));
        assert_eq!(pairs[0].left.output_str(), "a10o");
        assert_eq!(pairs[0].right.output_str(), "b10o");
        assert_eq!(pairs[2].game_id, 12);
        // 同输入两次结果相同
        let again: Vec<String> = blind_pairs(&base, &best, "V0", "S")
            .iter()
            .map(|p| format!("{}{}", p.pair_id, p.left_is))
            .collect();
        let first: Vec<String> = pairs
            .iter()
            .map(|p| format!("{}{}", p.pair_id, p.left_is))
            .collect();
        assert_eq!(again, first);
    }

    fn key(base: Option<&str>) -> BlindKey {
        BlindKey {
            base: base.map(str::to_string),
            best: "S".into(),
            pairs: vec![
                KeyPair {
                    pair_id: "g1-overview".into(),
                    left_is: "S".into(),
                },
                KeyPair {
                    pair_id: "g1-player".into(),
                    left_is: "V0".into(),
                },
                KeyPair {
                    pair_id: "g2-overview".into(),
                    left_is: "S".into(),
                },
            ],
        }
    }

    fn vote(id: &str, choice: Option<&str>, wrong: &str) -> Vote {
        Vote {
            pair_id: id.into(),
            choice: choice.map(str::to_string),
            useful: String::new(),
            wrong: wrong.into(),
        }
    }

    #[test]
    fn unblind_report_matches_ts_lines() {
        let votes = vec![
            vote("g1-overview", Some("L"), ""),
            vote("g1-player", Some("L"), ""),
            vote("g2-overview", Some("T"), "x"),
            vote("g9-player", Some("R"), ""),
            vote("g2-player", None, ""),
        ];
        let r = unblind_report(&key(Some("V0")), &votes);
        assert_eq!((r.voted, r.unknown, r.passed), (3, 1, false));
        assert_eq!(
            r.lines,
            vec![
                "S 对 V0 盲评胜率：50.0%（3 对已投）→ ❌ 未达标",
                "（跳过 1 票：pairId 不在 blind-key.json）",
                "- overview: 75.0%（2 对）",
                "- player: 0.0%（1 对）",
                "",
                "标注\"写错的一句\"：",
                "- g2-overview: x",
            ]
        );
    }

    #[test]
    fn unblind_defaults_base_to_v0_and_passes_at_65() {
        // R 且左边是 base → 右边是 best → 胜
        let votes = vec![
            vote("g1-player", Some("R"), ""),
            vote("g1-overview", Some("L"), ""),
            vote("g2-overview", Some("L"), ""),
        ];
        let r = unblind_report(&key(None), &votes);
        assert_eq!(r.rate, 1.0);
        assert!(r.passed);
        assert!(r.lines[0].starts_with("S 对 V0 盲评胜率：100.0%（3 对已投）→ ✅ 达标"));
    }
}
#[cfg(test)]
mod golden {
    use super::*;

    const METRICS: &str = include_str!("../../../tests/fixtures/ai-eval/metrics.golden.json");
    const BLIND: &str = include_str!("../../../tests/fixtures/ai-eval/blind.golden.json");

    #[derive(Deserialize)]
    struct Golden {
        mulberry32: Seq,
    }

    #[derive(Deserialize)]
    struct Seq {
        seed: u32,
        values: Vec<f64>,
    }

    #[derive(Deserialize)]
    struct BlindGolden {
        version: u32,
        kind: String,
        pairing: Vec<PairingCase>,
        unblind: Vec<UnblindCase>,
    }

    #[derive(Deserialize)]
    struct PairingCase {
        name: String,
        base: String,
        best: String,
        #[serde(rename = "baseRows")]
        base_rows: Vec<ResultRow>,
        #[serde(rename = "bestRows")]
        best_rows: Vec<ResultRow>,
        expected: PairingExpected,
    }

    #[derive(Deserialize)]
    struct PairingExpected {
        picked: Vec<i64>,
        pairs: Vec<ExpectedPair>,
    }

    #[derive(Deserialize)]
    struct ExpectedPair {
        #[serde(rename = "gameIndex")]
        game_index: usize,
        mode: String,
        #[serde(rename = "leftIs")]
        left_is: String,
        left: String,
        right: String,
    }

    #[derive(Deserialize)]
    struct UnblindCase {
        name: String,
        key: BlindKey,
        votes: Vec<Vote>,
        expected: UnblindExpected,
    }

    #[derive(Deserialize)]
    struct UnblindExpected {
        rate: f64,
        voted: usize,
        unknown: usize,
        passed: bool,
        lines: Vec<String>,
    }

    #[test]
    fn mulberry32_matches_ts_golden() {
        let g: Golden = serde_json::from_str(METRICS).expect("黄金可解析");
        assert_eq!(g.mulberry32.seed, BLIND_SEED);
        assert_eq!(g.mulberry32.values.len(), 64);
        let mut r = Mulberry32::new(g.mulberry32.seed);
        for (i, v) in g.mulberry32.values.iter().enumerate() {
            assert_eq!(r.next_f64(), *v, "第 {i} 个");
        }
    }

    #[test]
    fn blind_pairing_matches_ts_golden() {
        let g: BlindGolden = serde_json::from_str(BLIND).expect("黄金可解析");
        assert_eq!((g.version, g.kind.as_str()), (1, "ai-eval-blind"));
        assert_eq!(g.pairing.len(), 4);
        let (mut flipped, mut kept) = (0, 0);
        for c in &g.pairing {
            let a = eligible(&c.base_rows);
            assert_eq!(pick_games(&a), c.expected.picked, "{} 抽局", c.name);
            let pairs = blind_pairs(&c.base_rows, &c.best_rows, &c.base, &c.best);
            assert_eq!(pairs.len(), c.expected.pairs.len(), "{} 对数", c.name);
            for (i, (got, want)) in pairs.iter().zip(&c.expected.pairs).enumerate() {
                let id = format!("{} #{i}", c.name);
                assert_eq!(
                    got.pair_id,
                    format!("g{}-{}", want.game_index, want.mode),
                    "{id}"
                );
                assert_eq!(got.left_is, want.left_is, "{id} left_is");
                assert_eq!(got.left.output_str(), want.left, "{id} 左");
                assert_eq!(got.right.output_str(), want.right, "{id} 右");
                if want.left_is == c.best {
                    flipped += 1;
                } else {
                    kept += 1;
                }
            }
        }
        // 翻转分支与不翻转分支都被覆盖
        assert!(flipped > 0 && kept > 0, "flipped={flipped} kept={kept}");
        // 满语料：层上限 6/2/2/2 → 至多 12 局 24 对；空语料零对
        let full = g
            .pairing
            .iter()
            .find(|c| c.name == "full-corpus-caps")
            .unwrap();
        assert_eq!(
            (full.expected.picked.len(), full.expected.pairs.len()),
            (12, 24)
        );
        let empty = g.pairing.iter().find(|c| c.name == "empty-corpus").unwrap();
        assert!(blind_pairs(&empty.base_rows, &empty.best_rows, "V0", "S").is_empty());
    }

    #[test]
    fn unblind_matches_ts_golden() {
        let g: BlindGolden = serde_json::from_str(BLIND).expect("黄金可解析");
        assert_eq!(g.unblind.len(), 8);
        for c in &g.unblind {
            let r = unblind_report(&c.key, &c.votes);
            assert_eq!(r.lines, c.expected.lines, "{}", c.name);
            assert_eq!(r.rate, c.expected.rate, "{} rate", c.name);
            assert_eq!(
                (r.voted, r.unknown, r.passed),
                (c.expected.voted, c.expected.unknown, c.expected.passed),
                "{}",
                c.name
            );
        }
        let by_name = |n: &str| g.unblind.iter().find(|c| c.name == n).unwrap();
        assert!(
            unblind_report(
                &by_name("exactly-65-13of20").key,
                &by_name("exactly-65-13of20").votes
            )
            .passed
        );
        let zero = by_name("zero-votes");
        let r = unblind_report(&zero.key, &zero.votes);
        assert_eq!(r.rate, 0.0);
        assert!(r.lines[0].contains("0.0%"));
    }
}
