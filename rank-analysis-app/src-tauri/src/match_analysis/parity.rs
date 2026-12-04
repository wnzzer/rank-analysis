//! # 对拍：预期差异登记表与黄金比对（只给 `examples/parity_check.rs` 与测试用，子项目 2 随 TS 一起删）
//!
//! 黄金文件由 `scripts/parity/golden.eval.ts`（`kind: "lcu"`）与 `sgpGolden.eval.ts`（`kind: "sgp"`）用现有 TS 生成。
//! LCU 黄金：`{ version, kind, name, input: { game, slim, championNames, spellNames, spellFallback }, expected: { snapshot, remappedTimeline, timelineCards, teamContext, cardSelection, deaths, metrics, scores } }`；
//! v1 只有 `snapshot` / `remappedTimeline`，v2（P2）追加卡片三段，v3（P3）追加 `deaths` / `metrics` / `scores`；
//! 追加段由生成器在 P1-F1 / P1-F4 修复垫片下产出，所以 P1 修复在卡片层与评分层不需要登记项。三种版本都接受，各自只比到该版本有的段。
//! SGP 评分黄金（只有 v3）：`{ input: { summary, slim }, expected: { deaths, metrics, scores } }`，口径是基线管线的 `toScoringInputs`。
//! 唯一的比对前预处理是 P2-F1（摘掉 TS 给 remap 失配玩家出的全 0 视野卡，见 [`strip_p2_f1_cards`]）。
//!
//! 比对规则：数值 |差| ≤ [`NUM_TOLERANCE`]；字符串 / 布尔完全一致；数组等长且逐项按序比较；
//! 对象取键并集、缺键视同 `null`（TS `JSON.stringify` 会丢掉 undefined 字段）。
//! 任何差异先查登记表 [`EXPECTED_DIFFS`]，查不到即移植错误。
//!
//! **分阶段登记（P3 起）**：有 Rust 开关（[`Fixes`]）的修复登在 [`STAGED_FIXES`]。先关掉全部开关（R₀）与 TS 比，
//! 差异只按 [`EXPECTED_DIFFS`] 判定；再按落地顺序逐项打开，只比相邻两阶段 R_{k−1} → R_k，每处差异必须命中第 k 项登记。
//! 阶段谓词能看到前后两阶段的全部根（含只供重算的 `scoringInputs`），所以能整局重算新值，而不是只看路径。只在 v3 黄金上跑阶段。

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};

use super::input::{from_lcu, LcuGame, MatchInput, NameTable, SgpSummary};
use super::scoring::baseline::{lookup_thresholds, ScoringData};
use super::scoring::labels::{
    decide_label, decide_label_p3, LabelInput, VerdictLabel, P3_L1_TRANSITIONS,
};
use super::scoring::score::{
    score_players_with, score_snapshot_with, scoring_inputs_from_summary, snapshot_scoring_inputs,
    PlayerScore, PlayerScoringInput, ScoringContext, LANED_QUEUES,
};
use super::snapshot::{build_snapshot, MatchSnapshot};
use super::timeline::death::ally_text_p2_f2;
use super::timeline::geometry::fmt_time;
use super::timeline::respawn::{ally_proximity, dead_intervals};
use super::timeline::{
    build_snapshot_timeline_with, extract_numbers, select_cards, ReviewMode, RosterPlayer,
    TimelineCard,
};
use super::Fixes;
use crate::lcu::api::timeline::{SlimEvent, SlimTimeline};

/// 黄金生成时的打分数据：R₀ 入库基准与阈值（`builtAt` 2026-11-28T07:31:00.485Z，逐字节拷到 `tests/fixtures/scoring-data-r0/`）。
/// 黄金是 TS 用这份数据算的；入库基准换到 R₁（子项目 3a）后，对拍仍必须用它，否则分数差异与移植错误混在一起
pub(crate) static PARITY_SCORING_DATA: LazyLock<ScoringData> = LazyLock::new(|| ScoringData {
    baseline: serde_json::from_str(include_str!(
        "../../tests/fixtures/scoring-data-r0/baseline.json"
    ))
    .expect("对拍基准可解析"),
    thresholds: serde_json::from_str(include_str!(
        "../../tests/fixtures/scoring-data-r0/thresholds.json"
    ))
    .expect("对拍阈值可解析"),
});

/// 黄金格式版本（与 `scripts/parity/golden.eval.ts` / `sgpGolden.eval.ts` 的 `GOLDEN_VERSION` 同步）
pub const GOLDEN_VERSION: u64 = 3;
/// 仍接受的最低版本：v1 黄金只比 P1 部分
pub const MIN_GOLDEN_VERSION: u64 = 1;
/// v2 黄金 `expected` 里 P2 追加的三个键（缺一即报错）
pub const P2_KEYS: [&str; 3] = ["timelineCards", "teamContext", "cardSelection"];
/// v3 黄金 `expected` 里 P3 追加的三个键（缺一即报错；SGP 黄金只有这三个）
pub const P3_KEYS: [&str; 3] = ["deaths", "metrics", "scores"];
/// 数值对拍容差（绝对差）
pub const NUM_TOLERANCE: f64 = 1e-9;

/// 一条有意的行为差异登记。
///
/// - `paths`: 归一化字段路径（下标写 `[*]`），或以 `**` 结尾的前缀；一处修复可能落在多个字段上
/// - `queues`: 只放行这些队列的局；空切片表示不限队列（能限就限，免得吞掉别的队列的移植错误）
/// - `when`: 取值谓词（见 [`DiffValues`]）；有谓词时路径命中且谓词成立才算登记内，
///   只放行「修复本该产生的那种值变化」，同一字段的其他差异仍报错
/// - `test`: 覆盖此差异的测试名
/// - `affects_score`: 影响总分 / 标签时为 true，须附 106 条标注复测（一致率 ≥ 51%）
#[derive(Debug, Clone)]
pub struct ExpectedDiff {
    pub id: &'static str,
    pub paths: &'static [&'static str],
    pub queues: &'static [i64],
    pub when: Option<fn(&DiffValues<'_>) -> bool>,
    pub ts: &'static str,
    pub rust: &'static str,
    pub reason: &'static str,
    pub test: &'static str,
    pub affects_score: bool,
}

/// 登记谓词看到的一处差异的取值
///
/// - `expected` / `actual`: 该字段的 TS 值 / Rust 值
/// - `actual_parent`: Rust 输出里该字段所在的对象（如同一名玩家），供谓词对照兄弟字段；取不到为 `None`
/// - `cards`: 差异落在 `timelineCards[i].…` 之下时，TS（经 P2-F1 预处理）与 Rust 的第 i 张卡，供谓词对照整张卡；其他路径为 `None`
/// - `expected_roots`: TS 侧同名比对根（黄金 `expected.snapshot` / `expected.remappedTimeline`），供谓词要求两侧一致；自建表测试可传空切片
/// - `actual_roots`: Rust 侧各比对根（`snapshot` / `remappedTimeline` / …，后者与 TS 逐字段对拍过），供需要整局上下文（名册、帧）的谓词查；自建表测试可传空切片
#[derive(Debug, Clone, Copy)]
pub struct DiffValues<'a> {
    pub expected: &'a Value,
    pub actual: &'a Value,
    pub actual_parent: Option<&'a Value>,
    pub cards: Option<(&'a Value, &'a Value)>,
    pub expected_roots: &'a [(&'a str, &'a Value)],
    pub actual_roots: &'a [(&'a str, &'a Value)],
}

/// 差异路径在某张卡之下（`timelineCards[i].…`）时，取 TS / Rust 的第 i 张卡；整卡路径与其他根为 `None`
fn card_pair<'a>(
    expected: &'a Value,
    actual: &'a Value,
    path: &str,
) -> Option<(&'a Value, &'a Value)> {
    let rest = path.strip_prefix("timelineCards[")?;
    let end = rest.find(']')?;
    if !rest[end + 1..].starts_with('.') {
        return None;
    }
    let i = rest[..end].parse::<usize>().ok()?;
    Some((expected.get(i)?, actual.get(i)?))
}

/// 按根名取比对根
fn root<'a>(roots: &[(&str, &'a Value)], name: &str) -> Option<&'a Value> {
    roots.iter().find(|(r, _)| *r == name).map(|(_, v)| *v)
}

impl ExpectedDiff {
    /// 该登记是否放行 `queue_id` 局里 `path` 处取值为 `values` 的差异
    pub fn covers(&self, path: &str, queue_id: i64, values: &DiffValues<'_>) -> bool {
        (self.queues.is_empty() || self.queues.contains(&queue_id))
            && self.paths.iter().any(|p| path_matches(p, path))
            && self.when.is_none_or(|f| f(values))
    }
}

/// P1-F3 谓词：TS 为 0 或 null（读了废弃字段），Rust 为数字，且等于同一玩家 Rust 的
/// `visionWardsBought`（该兄弟字段仍与 TS 直接比对，可作基准）
fn f3_zero_to_vision_wards_bought(v: &DiffValues<'_>) -> bool {
    let ts_zero = v.expected.is_null() || v.expected.as_f64() == Some(0.0);
    let sibling = v.actual_parent.map(|p| &p["visionWardsBought"]);
    ts_zero && v.actual.is_number() && sibling == Some(v.actual)
}

/// P1-F4 谓词：TS 拼名 `gameName#tagLine` 的某一段缺失（空串或整段 `undefined`），
/// 且 Rust 给出的正是规则对应的兜底名。
///
/// - TS 为 `g#` / `g#undefined`（g 非空且不是 `undefined`）→ Rust 必须恰为 `g`
/// - TS 以 `#` / `undefined#` 开头（含 `#`、`undefined#undefined`）→ Rust 走 summonerName / 未知玩家，
///   不得含 `#` 或 `undefined`
///
/// `undefined` 只按整段匹配，名字里恰好含 "undefined" 的真实玩家不会被放行。
fn f4_display_name_fallback(v: &DiffValues<'_>) -> bool {
    let (Some(ts), Some(rust)) = (v.expected.as_str(), v.actual.as_str()) else {
        return false;
    };
    let Some((game_name, tag_line)) = ts.split_once('#') else {
        return false;
    };
    let missing = |s: &str| s.is_empty() || s == "undefined";
    if !missing(game_name) {
        missing(tag_line) && rust == game_name
    } else {
        !rust.contains('#') && !rust.contains("undefined")
    }
}

/// 视野卡分桶宽度（毫秒），同 `timeline::vision` 的 `BUCKET_MS`
const VISION_BUCKET_MS: f64 = 600000.0;

/// 一侧（TS 或 Rust）的 `snapshot` 名册里有 `pid`、且 `remappedTimeline` 的任何帧里都没有它时，
/// 返回 (该玩家英雄名, 末帧时间戳；无帧为 0)；否则（含缺根、缺字段）为 `None`
fn unmapped_player_context(roots: &[(&str, &Value)], pid: i64) -> Option<(String, f64)> {
    let player = root(roots, "snapshot")?["players"]
        .as_array()?
        .iter()
        .find(|p| p["participantId"].as_i64() == Some(pid))?;
    let frames = root(roots, "remappedTimeline")?["frames"].as_array()?;
    let has_pid = |f: &Value| {
        f["players"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|p| p["participantId"].as_i64() == Some(pid)))
    };
    if frames.iter().any(has_pid) {
        return None;
    }
    let last_ts = frames
        .last()
        .and_then(|f| f["timestamp"].as_f64())
        .unwrap_or(0.0);
    Some((player["champion"].as_str()?.to_string(), last_ts))
}

/// P2-F1 谓词：差异是「TS 有、Rust 无」的一整张卡（Rust 侧为 `null`，由 [`strip_p2_f1_cards`] 产生），且
///
/// - 卡是视野卡：kind `vision`、subjects 恰为一名玩家、minute 0、weight 0.5
/// - TS 与 Rust 两侧（各自的快照名册与 remap 后时间线）都认定该玩家在名册里、在任何帧里都没出现（remap 失配），且两侧英雄名与末帧时间一致
/// - 文本恰为该玩家的全 0 视野卡（英雄名取名册、分桶数按末帧时间与 TS 同式重算）
fn p2_f1_vision_card_of_unmapped_player(v: &DiffValues<'_>) -> bool {
    let card = v.expected;
    if !v.actual.is_null()
        || card["kind"] != "vision"
        || card["minute"].as_f64() != Some(0.0)
        || card["weight"].as_f64() != Some(0.5)
    {
        return false;
    }
    let Some(pid) = card["subjects"]
        .as_array()
        .filter(|s| s.len() == 1)
        .and_then(|s| s[0].as_i64())
    else {
        return false;
    };
    // TS 与 Rust 两侧都须认定「名册里有、帧里没有」，且英雄名、末帧时间一致
    let (Some(ts_side), Some(rust_side)) = (
        unmapped_player_context(v.expected_roots, pid),
        unmapped_player_context(v.actual_roots, pid),
    ) else {
        return false;
    };
    if ts_side != rust_side {
        return false;
    }
    let (champion, last_ts) = rust_side;
    let buckets = 1_i64.max((last_ts / VISION_BUCKET_MS).ceil() as i64);
    let zeros: Vec<String> = (0..buckets)
        .map(|i| format!("{}-{}分钟 插眼0 排眼0", i * 10, (i + 1) * 10))
        .collect();
    card["text"].as_str() == Some(format!("{champion} 视野｜{}｜真眼 0", zeros.join("｜")).as_str())
}

/// P2-F1 比对前预处理：从 TS 卡片里摘掉满足 [`p2_f1_vision_card_of_unmapped_player`] 的卡，
/// 每张记一处差异（路径 `timelineCards[<TS 原下标>]`、Rust 侧 `null`，随后照常经登记表判定）。
///
/// 有卡被摘时，先断言 TS 视野卡 id 按数组顺序恰为 `V1..Vn`（TS 编号规则：每类按排序后次序编号），
/// 再把每张剩余视野卡 `Vk` 改成 `V(k - 它之前被摘掉的视野卡数)`，并对 TS `cardSelection` 做同样的改名、删掉被摘卡的 id。
/// 只摘卡、不改其余卡的任何字段；若 TS 选卡在没有这张卡时本该不同（改名推不出的变化），会照常以登记表外差异暴露
///
/// # 错误
/// 有卡要摘、但 TS 视野卡 id 不是按序连续的 `V1..Vn`（无法安全重编号）
fn strip_p2_f1_cards(
    cards: &mut Value,
    selection: &mut Value,
    expected_roots: &[(&str, &Value)],
    actual_roots: &[(&str, &Value)],
) -> Result<Vec<Diff>, String> {
    let Some(list) = cards.as_array_mut() else {
        return Ok(Vec::new());
    };
    let original = std::mem::take(list);
    let strip: Vec<bool> = original
        .iter()
        .map(|card| {
            p2_f1_vision_card_of_unmapped_player(&DiffValues {
                expected: card,
                actual: &Value::Null,
                actual_parent: None,
                cards: None,
                expected_roots,
                actual_roots,
            })
        })
        .collect();
    if !strip.contains(&true) {
        *list = original;
        return Ok(Vec::new());
    }
    let vision_ids: Vec<Option<&str>> = original
        .iter()
        .filter(|c| c["kind"] == "vision")
        .map(|c| c["id"].as_str())
        .collect();
    let contiguous = vision_ids
        .iter()
        .enumerate()
        .all(|(i, id)| *id == Some(format!("V{}", i + 1).as_str()));
    if !contiguous {
        return Err(format!(
            "P2-F1 摘卡前 TS 视野卡 id 不是按序连续的 V1..V{}：{vision_ids:?}",
            vision_ids.len()
        ));
    }
    let mut removed: Vec<Diff> = Vec::new();
    let mut removed_ids: BTreeSet<String> = BTreeSet::new();
    let mut renamed: HashMap<String, String> = HashMap::new();
    let (mut k, mut shift) = (0usize, 0usize);
    for (i, (mut card, strip)) in original.into_iter().zip(strip).enumerate() {
        let is_vision = card["kind"] == "vision";
        if is_vision {
            k += 1;
        }
        if strip {
            removed_ids.insert(format!("V{k}"));
            shift += 1;
            removed.push(Diff {
                path: format!("timelineCards[{i}]"),
                expected: card,
                actual: Value::Null,
                registered: None,
            });
            continue;
        }
        if is_vision && shift > 0 {
            let new_id = format!("V{}", k - shift);
            renamed.insert(format!("V{k}"), new_id.clone());
            card["id"] = Value::from(new_id);
        }
        list.push(card);
    }
    let rewrite = |ids: &mut Value| {
        if let Some(arr) = ids.as_array_mut() {
            *arr = std::mem::take(arr)
                .into_iter()
                .filter(|id| id.as_str().is_none_or(|s| !removed_ids.contains(s)))
                .map(|id| match id.as_str().and_then(|s| renamed.get(s)) {
                    Some(new_id) => Value::from(new_id.as_str()),
                    None => id,
                })
                .collect();
        }
    };
    if selection.is_object() {
        rewrite(&mut selection["overview"]);
        if let Some(players) = selection.get_mut("players").and_then(Value::as_object_mut) {
            players.values_mut().for_each(rewrite);
        }
    }
    Ok(removed)
}

/// 卡片的 `numbers` 是否恰为其 `text` 的 [`extract_numbers`]（数字由文本派生，文本差异核过后数字差异随之可解释）
fn numbers_match_text(card: &Value) -> bool {
    let (Some(text), Some(numbers)) = (card["text"].as_str(), card["numbers"].as_array()) else {
        return false;
    };
    let got: Vec<Option<f64>> = numbers.iter().map(Value::as_f64).collect();
    let want: Vec<Option<f64>> = extract_numbers(text).into_iter().map(Some).collect();
    got == want
}

/// 转折卡文本的取值（`{from}-{to} 经济转折：{lead} → {lead}（{方} +N）｜期间：…`）
///
/// - `from` / `to`: `m:ss` 原文
/// - `start` / `end` / `delta`: 带符号经济差（蓝方领先为正）；`delta` 按 TS 规则 `delta > 0 ? 蓝方 : 红方` 还原符号
/// - `during`: `期间：` 之后的原文
#[derive(Debug, PartialEq)]
struct TurnText<'a> {
    from: &'a str,
    to: &'a str,
    start: i64,
    end: i64,
    delta: i64,
    during: &'a str,
}

/// TS `lead` 的逆：`持平` → 0，`蓝方领先 N` → N，`红方领先 N` → -N（N 为正整数）
fn parse_lead(s: &str) -> Option<i64> {
    if s == "持平" {
        return Some(0);
    }
    let positive = |n: &str| n.parse::<i64>().ok().filter(|v| *v > 0);
    if let Some(n) = s.strip_prefix("蓝方领先 ") {
        return positive(n);
    }
    positive(s.strip_prefix("红方领先 ")?).map(|v| -v)
}

/// 解析转折卡文本；格式不符为 `None`
fn parse_turn_text(text: &str) -> Option<TurnText<'_>> {
    let (head, during) = text.split_once("｜期间：")?;
    let (range, swing) = head.split_once(" 经济转折：")?;
    let (from, to) = range.split_once('-')?;
    let (leads, side) = swing.strip_suffix('）')?.split_once('（')?;
    let (start, end) = leads.split_once(" → ")?;
    let (side, abs) = side.split_once(" +")?;
    let abs: i64 = abs.parse().ok().filter(|v| *v >= 0)?;
    let delta = match side {
        "蓝方" if abs > 0 => abs,
        "红方" => -abs,
        _ => return None,
    };
    Some(TurnText {
        from,
        to,
        start: parse_lead(start)?,
        end: parse_lead(end)?,
        delta,
        during,
    })
}

/// P2-F3 谓词（转折卡 `text` / `numbers`）：TS 与 Rust 都是转折卡、时间窗与「期间」原文相同，且两侧经济差
/// 恰为各自口径在该窗口首尾两帧（Rust remap 后时间线，已与 TS 对拍）上的取值：
///
/// - TS 口径：帧内每人按名册查队伍，蓝方 +、其余（含名册外 pid）−
/// - Rust 口径：名册外 pid 不计；两口径之差恰为名册外玩家的经济（一倍，不是两倍：TS 只是把它记进红方）
///
/// 名册外玩家改变了 TS 选中的窗口时（卡片增减、时间窗不同）不放行，以登记表外差异暴露
fn p2_f3_turn_ignores_unrostered(v: &DiffValues<'_>) -> bool {
    let Some((ts_card, rust_card)) = v.cards else {
        return false;
    };
    if ts_card["kind"] != "turn" || rust_card["kind"] != "turn" {
        return false;
    }
    let (Some(ts), Some(rust)) = (
        ts_card["text"].as_str().and_then(parse_turn_text),
        rust_card["text"].as_str().and_then(parse_turn_text),
    ) else {
        return false;
    };
    if (ts.from, ts.to, ts.during) != (rust.from, rust.to, rust.during)
        || ts.delta != ts.end - ts.start
        || rust.delta != rust.end - rust.start
    {
        return false;
    }
    let (Some(snapshot), Some(tl)) = (
        root(v.actual_roots, "snapshot"),
        root(v.actual_roots, "remappedTimeline"),
    ) else {
        return false;
    };
    let (Some(players), Some(frames)) = (snapshot["players"].as_array(), tl["frames"].as_array())
    else {
        return false;
    };
    let team_of: HashMap<i64, i64> = players
        .iter()
        .filter_map(|p| Some((p["participantId"].as_i64()?, p["teamId"].as_i64()?)))
        .collect();
    // (TS 口径, Rust 口径)；帧数据不全时为 None
    let diffs_at = |f: &Value| -> Option<(i64, i64)> {
        let (mut ts_sum, mut rust_sum) = (0, 0);
        for p in f["players"].as_array()? {
            let gold = p["totalGold"].as_i64()?;
            let team = team_of.get(&p["participantId"].as_i64()?);
            ts_sum += if team == Some(&100) { gold } else { -gold };
            rust_sum += match team {
                Some(100) => gold,
                Some(_) => -gold,
                None => 0,
            };
        }
        Some((ts_sum, rust_sum))
    };
    let Some(i) = frames
        .iter()
        .position(|f| f["timestamp"].as_f64().map(fmt_time).as_deref() == Some(rust.from))
    else {
        return false;
    };
    let Some(last) = frames.get(i + 2) else {
        return false;
    };
    if last["timestamp"].as_f64().map(fmt_time).as_deref() != Some(rust.to) {
        return false;
    }
    let (Some((ts_start, rust_start)), Some((ts_end, rust_end))) =
        (diffs_at(&frames[i]), diffs_at(last))
    else {
        return false;
    };
    (ts.start, ts.end, rust.start, rust.end) == (ts_start, ts_end, rust_start, rust_end)
        && numbers_match_text(ts_card)
        && numbers_match_text(rust_card)
}

/// 按路径（如 `scores[3]`、`deaths[2].absentPartner`）取值；`roots` 给出各根名对应的值
fn value_at<'a>(roots: &[(&str, &'a Value)], path: &str) -> Option<&'a Value> {
    let root_len = path.find(['.', '[']).unwrap_or(path.len());
    let (_, mut cur) = roots.iter().find(|(r, _)| *r == &path[..root_len])?;
    let mut rest = &path[root_len..];
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('[') {
            let end = r.find(']')?;
            cur = cur.get(r[..end].parse::<usize>().ok()?)?;
            rest = &r[end + 1..];
        } else {
            let r = rest.strip_prefix('.')?;
            let end = r.find(['.', '[']).unwrap_or(r.len());
            cur = cur.get(&r[..end])?;
            rest = &r[end..];
        }
    }
    Some(cur)
}

/// 按差异路径（如 `snapshot.players[3].kda`）取其父对象；`roots` 给出各根名对应的值
fn parent_of<'a>(roots: &[(&str, &'a Value)], path: &str) -> Option<&'a Value> {
    value_at(roots, &path[..path.rfind('.')?])
}

/// 预期差异登记表：经用户批准的 TS 疑似问题修复（编号 `P1-Fn`，Task 12）。
/// 表外的一切不一致都是移植错误。
///
/// P1-F2（isMe 按 puuid）**故意不登记**：对拍的 `me_puuid` 取输入里的战绩查询对象，与 TS 的
/// `currentPlayerKey` 是同一人，A/B 与本人 50 局 isMe 零差异；只有改名 / 显示名撞车局会分歧，
/// 那种局出现时应作为登记表外差异暴露、由人判断，而不是被路径放行吞掉。行为由单测
/// `input::tests::should_mark_me_by_puuid_when_renamed` 覆盖。
pub const EXPECTED_DIFFS: &[ExpectedDiff] = &[ExpectedDiff {
    id: "P1-F1",
    paths: &[
        "snapshot.modeContext.kind",
        "snapshot.modeContext.description",
        "snapshot.modeContext.hasLanes",
        "snapshot.modeContext.championAssignment",
        "snapshot.players[*].teamPosition",
        "snapshot.players[*].vsLaneOpponent",
        "snapshot.teams[*].players[*].teamPosition",
        "snapshot.teams[*].players[*].vsLaneOpponent",
    ],
    queues: &[400],
    when: None,
    ts: "队列 400（普通征召）不在 RANKED_QUEUE_IDS，兜底成大乱斗：kind=aram、hasLanes=false、\
         championAssignment=random-with-bench，分路走推断、vsLaneOpponent 恒为 null",
    rust:
        "400 与 420/440 同为有分路的排位类：kind=ranked、hasLanes=true、championAssignment=pick，\
           分路走选秀槽位（position.rs 已把 400 列为槽位队列），有对位差值",
    reason: "400 是有 BP、有分路的征召模式；TS 两处口径矛盾，槽位分路与对位差值在 400 永远不生效。\
             会改变 400 局的评分口径，标注复测：P3（评分进 Rust 后执行）",
    test: "mode::tests::should_classify_400_as_ranked_with_lanes, \
           snapshot::tests::should_assign_slot_positions_for_normal_draft_400, \
           parity::tests::should_match_ts_golden_regression_a_queue_400",
    affects_score: true,
}, ExpectedDiff {
    id: "P1-F3",
    paths: &[
        "snapshot.players[*].controlWardsPlaced",
        "snapshot.teams[*].players[*].controlWardsPlaced",
    ],
    queues: &[],
    when: Some(f3_zero_to_vision_wards_bought),
    ts: "controlWardsPlaced = stats.sightWardsBoughtInGame ?? null（已废弃字段，原始 LCU 战绩里恒为 0）",
    rust: "controlWardsPlaced = stats.visionWardsBoughtInGame（真眼购买数）；app 的 Game 不带该字段时仍为 null",
    reason: "回归局 A/B 共 20 人 sightWardsBoughtInGame 全为 0；visionWardsBoughtInGame 16 人非 0，\
             20 人中 16 人与时间线 ITEM_PURCHASED itemId 2055（真眼）次数相等，不等的 4 人都是辅助位且 LCU 数更大。\
             快照字段不进评分（评分的真眼指标取时间线 WARD_PLACED）",
    test: "snapshot::tests::should_read_control_wards_from_vision_wards_bought, \
           parity::tests::should_require_control_wards_to_match_rust_vision_wards_bought, \
           parity::tests::should_flag_control_ward_mutation_outside_predicate, \
           parity::tests::should_match_ts_golden_regression_a, \
           parity::tests::should_match_ts_golden_regression_b, \
           parity::tests::should_match_ts_golden_regression_a_queue_400, \
           parity::tests::should_match_ts_golden_regression_a_missing_names",
    affects_score: false,
}, ExpectedDiff {
    id: "P1-F4",
    paths: &[
        "snapshot.players[*].name",
        "snapshot.teams[*].players[*].name",
        "snapshot.players[*].vsLaneOpponent.opponentName",
        "snapshot.teams[*].players[*].vsLaneOpponent.opponentName",
    ],
    queues: &[],
    when: Some(f4_display_name_fallback),
    ts: "`${gameName}#${tagLine}`：缺字段拼出 \"undefined#undefined\" / \"甲#undefined\"，缺 player 抛错",
    rust: "gameName#tagLine → gameName → summonerName → 未知玩家（空串视同缺失）；缺整条身份仍为 玩家<pid>；\
           本人键 currentPlayerKey 用同一规则",
    reason: "显示名会进 AI 提示词与界面，不能出现 undefined。只有缺名局会出差异（真实国服数据极少）。\
             isMe 不登记：有 puuid 时按 puuid 判定、与显示名无关；无 puuid 时本人键与显示名同规则，\
             isMe 若因此变化会作为登记表外差异暴露",
    test: "input::tests::should_build_display_name_with_fallbacks, \
           input::tests::should_name_missing_player_and_missing_identity, \
           input::tests::should_mark_me_when_tag_line_missing, \
           parity::tests::should_accept_only_rule_shaped_display_name_fallbacks, \
           parity::tests::should_match_ts_golden_regression_a_missing_names, \
           parity::tests::should_match_ts_golden_regression_a_app_blank_names",
    affects_score: false,
}, ExpectedDiff {
    id: "P2-F1",
    // 整卡缺失：由 strip_p2_f1_cards 在比对前摘卡产生，路径是整张卡（diff_json 自身从不产出这种路径）
    paths: &["timelineCards[*]"],
    queues: &[],
    when: Some(p2_f1_vision_card_of_unmapped_player),
    ts: "名册里每人一张视野卡；remap 失配的玩家（帧里一次都没出现、事件记成 0）也出一张全 0 卡",
    rust: "帧里一次都没出现的玩家不出视野卡；比对前从 TS 卡片里摘掉这张卡，剩余视野卡与选卡按 TS 编号规则重编号",
    reason: "全 0 视野卡会被模型读成「全场没插眼」，而实际是数据对不上。真实语料 0 处命中（puuid 失配极少），\
             由 TS 实生成的失配变体黄金覆盖。只影响卡片文本，不进评分",
    test: "timeline::vision::tests::should_skip_vision_card_for_player_without_frames, \
           parity::tests::should_match_ts_golden_regression_a_remap_miss, \
           parity::tests::should_strip_only_all_zero_vision_card_of_unmapped_player, \
           parity::tests::should_flag_vision_card_kept_for_unmapped_player, \
           parity::tests::should_renumber_vision_cards_and_selection_after_strip, \
           parity::tests::should_fail_loudly_on_non_contiguous_vision_ids",
    affects_score: false,
}, ExpectedDiff {
    id: "P2-F3",
    paths: &[
        "timelineCards[*].text",
        "timelineCards[*].numbers[*]",
        "timelineCards[*].numbers.length",
    ],
    queues: &[],
    when: Some(p2_f3_turn_ignores_unrostered),
    ts: "经济差逐帧求和时按名册查队伍，查不到队伍的 participantId（名册外）记进红方（`teamOf.get(pid) === 100 ? + : -`）",
    rust: "名册外的 participantId 两边都不计；名册内非蓝方仍记红方（同 TS）",
    reason: "名册外玩家不属于任何一方，记进红方会凭空制造经济摆动。LCU 路径 remap 会丢掉对不上的帧玩家，\
             正常语料 0 处命中（SGP 路径不 remap，SUMMARY 缺人时可能出现）。只登记两侧选中同一窗口、仅经济差数值不同的卡；\
             名册外玩家改变了窗口选择时以登记表外差异暴露。转折卡不进评分",
    test: "timeline::turn::tests::should_ignore_frame_players_missing_from_roster, \
           parity::tests::should_accept_only_unrostered_gold_shift_in_turn_card, \
           parity::tests::should_parse_turn_card_text",
    affects_score: false,
}];

/// 分阶段谓词看到的一处差异
///
/// - `before` / `after`: 前一阶段（R_{k−1}）与本阶段（R_k）在 `path` 处的值
/// - `before_roots` / `after_roots`: 两阶段的全部根（比对根 + 只供重算的 `scoringInputs`）
#[derive(Debug, Clone, Copy)]
pub struct StageValues<'a> {
    pub path: &'a str,
    pub before: &'a Value,
    pub after: &'a Value,
    pub before_roots: &'a [(&'a str, &'a Value)],
    pub after_roots: &'a [(&'a str, &'a Value)],
}

/// 一条分阶段登记的修复（字段含义同 [`ExpectedDiff`]；`paths` 经 [`stage_path`] 归一后逐字相等，不支持 `**`）
///
/// - `tag`: 给每处命中的差异分类（P3-L1 为「胜负 旧→新」），只用于报告各转换的命中人数，不参与放行
/// - `verify`: 对本阶段（R_k）全部根的逐人校验，不依赖前一阶段有没有差异；返回的差异一律是登记表外（P3-L1：每个人的标签都必须等于重算的新标签，
///   抓「该变没变」——前后阶段标签相同就不会出现在差异里）
#[derive(Debug, Clone)]
pub struct StagedFix {
    pub id: &'static str,
    pub paths: &'static [&'static str],
    pub queues: &'static [i64],
    pub when: fn(&StageValues<'_>) -> bool,
    pub tag: fn(&StageValues<'_>) -> Option<String>,
    pub verify: fn(&[(&str, &Value)]) -> Vec<Diff>,
    pub ts: &'static str,
    pub rust: &'static str,
    pub reason: &'static str,
    pub test: &'static str,
    pub affects_score: bool,
}

impl StagedFix {
    /// 该登记是否放行 `queue_id` 局里取值为 `v` 的一处阶段差异
    pub fn covers(&self, queue_id: i64, v: &StageValues<'_>) -> bool {
        (self.queues.is_empty() || self.queues.contains(&queue_id))
            && self.paths.contains(&stage_path(v.path).as_str())
            && (self.when)(v)
    }
}

/// 阶段路径归一：数组下标 → `[*]`（同 [`normalize_path`]），`metrics` 根下的 participantId 键 → `{pid}`
pub fn stage_path(path: &str) -> String {
    let normalized = normalize_path(path);
    match normalized.strip_prefix("metrics.") {
        Some(rest) => match rest.split_once('.') {
            Some((pid, tail)) if !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) => {
                format!("metrics.{{pid}}.{tail}")
            }
            _ => normalized,
        },
        None => normalized,
    }
}

/// 第 `stage` 阶段的修复开关：打开 [`STAGED_FIXES`] 的前 `stage` 项（0 = 全关）
pub fn fixes_through(stage: usize) -> Fixes {
    Fixes {
        p3_l1: stage >= 1,
        p2_f2: stage >= 2,
    }
}

/// P2-F2 前一阶段死亡卡的「最近队友」段
static P2_F2_BEFORE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^最近队友约 ([0-9]+) 码$").expect("合法正则"));
/// P2-F2 本阶段：有未倒队友
static P2_F2_AFTER_NEAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^最近存活队友约 ([0-9]+) 码（([0-9]+) 名队友已先倒）$").expect("合法正则")
});
/// P2-F2 本阶段：有位置的队友都已倒
static P2_F2_AFTER_NONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^存活队友：无（([0-9]+) 名队友已先倒）$").expect("合法正则"));

/// 死亡卡的「队友」段改写是否合法：前为 `最近队友约 N 码`，后为带先倒人数（≥1）的写法，且距离只增不减
fn p2_f2_ally_segment(before: &str, after: &str) -> bool {
    let Some(b) = P2_F2_BEFORE.captures(before) else {
        return false;
    };
    let Ok(old_n) = b[1].parse::<i64>() else {
        return false;
    };
    if let Some(a) = P2_F2_AFTER_NEAR.captures(after) {
        let (Ok(n), Ok(k)) = (a[1].parse::<i64>(), a[2].parse::<i64>()) else {
            return false;
        };
        return n >= old_n && k >= 1;
    }
    P2_F2_AFTER_NONE
        .captures(after)
        .is_some_and(|a| a[1].parse::<i64>().is_ok_and(|k| k >= 1))
}

/// 两张卡是否为「只改了队友段」的同一张死亡卡
fn p2_f2_death_card(before: &Value, after: &Value) -> bool {
    if before["kind"] != "death" || after["kind"] != "death" {
        return false;
    }
    if ["id", "subjects", "minute", "weight"]
        .iter()
        .any(|k| before[*k] != after[*k])
    {
        return false;
    }
    let (Some(bt), Some(at)) = (before["text"].as_str(), after["text"].as_str()) else {
        return false;
    };
    let (bs, as_): (Vec<&str>, Vec<&str>) = (bt.split('｜').collect(), at.split('｜').collect());
    if bs.len() != as_.len() {
        return false;
    }
    let changed: Vec<usize> = (0..bs.len()).filter(|&i| bs[i] != as_[i]).collect();
    changed.len() == 1
        && p2_f2_ally_segment(bs[changed[0]], as_[changed[0]])
        && numbers_match_text(before)
        && numbers_match_text(after)
}

/// 差异路径落在 `timelineCards[i]` 之下时的 i
fn card_index(path: &str) -> Option<usize> {
    let rest = path.strip_prefix("timelineCards[")?;
    rest[..rest.find(']')?].parse().ok()
}

/// P2-F2 谓词：只放行卡片路径，且该卡前后是同一张死亡卡、只改了「队友」段（[`p2_f2_death_card`]）。
/// 阵亡归责不看开关，`deaths` / `metrics` / `scores` 在本阶段的任何变化都不放行
fn p2_f2_dead_allies(v: &StageValues<'_>) -> bool {
    let Some(i) = card_index(v.path) else {
        return false;
    };
    let path = format!("timelineCards[{i}]");
    match (
        value_at(v.before_roots, &path),
        value_at(v.after_roots, &path),
    ) {
        (Some(b), Some(a)) => p2_f2_death_card(b, a),
        _ => false,
    }
}

/// P2-F2 分类：死亡卡 `.text` 记 `死亡卡 最近队友→最近存活队友` / `死亡卡 最近队友→存活队友：无`
fn p2_f2_tag(v: &StageValues<'_>) -> Option<String> {
    if card_index(v.path).is_none() || !v.path.ends_with(".text") {
        return None;
    }
    let kind = if v.after.as_str()?.contains("｜存活队友：无（") {
        "存活队友：无"
    } else {
        "最近存活队友"
    };
    Some(format!("死亡卡 最近队友→{kind}"))
}

/// P2-F2 逐卡校验（抓「该变没变」——开关没接到卡片层时前后阶段相同，谓词看不到差异）：按本阶段的 remap 后时间线与名册
/// 重算每次名册内阵亡的「队友」段，对应死亡卡（同一死者、同一分钟）里必须恰好出现该段。无卡片根（SGP 黄金、无时间线）时不核；
/// 时间线 / 快照解析失败或找不到对应死亡卡时记为登记表外差异。差异只写队友段，不带卡片原文（含玩家名）
fn p2_f2_verify(roots: &[(&str, &Value)]) -> Vec<Diff> {
    let mut out = Vec::new();
    let Some(cards) = root(roots, "timelineCards").and_then(Value::as_array) else {
        return out;
    };
    let tl = root(roots, "remappedTimeline")
        .and_then(|v| serde_json::from_value::<SlimTimeline>(v.clone()).ok());
    let snap = root(roots, "snapshot")
        .and_then(|v| serde_json::from_value::<MatchSnapshot>(v.clone()).ok());
    let (Some(tl), Some(snap)) = (tl, snap) else {
        push_diff(
            &mut out,
            "timelineCards<无法重算 P2-F2 队友段>".to_string(),
            Value::from("remappedTimeline + snapshot"),
            Value::Null,
        );
        return out;
    };
    let roster: Vec<RosterPlayer> = snap.players.iter().map(RosterPlayer::from).collect();
    let intervals = dead_intervals(&tl);
    for e in &tl.events {
        let SlimEvent::ChampionKill {
            timestamp,
            victim_id,
            x,
            y,
            ..
        } = e
        else {
            continue;
        };
        // 名册 pid 重复时后者覆盖（同 build_death_cards 的 HashMap）
        let Some(victim) = roster.iter().rev().find(|r| r.participant_id == *victim_id) else {
            continue;
        };
        let want = ally_text_p2_f2(&ally_proximity(
            &tl, &roster, victim, *x, *y, *timestamp, &intervals,
        ));
        let minute = *timestamp as f64 / 60000.0;
        let found = cards.iter().enumerate().find(|(_, c)| {
            c["kind"] == "death"
                && c["subjects"][0].as_i64() == Some(*victim_id)
                && c["minute"].as_f64() == Some(minute)
        });
        let Some((i, card)) = found else {
            push_diff(
                &mut out,
                format!("timelineCards<缺 {victim_id} 号在 {minute} 分的死亡卡>"),
                Value::from(want),
                Value::Null,
            );
            continue;
        };
        let text = card["text"].as_str().unwrap_or_default();
        if !text.contains(&format!("｜{want}｜")) {
            push_diff(
                &mut out,
                format!("timelineCards[{i}].allySegment<未按 P2-F2 重算>"),
                Value::from(want),
                text.split('｜').nth(3).map_or(Value::Null, Value::from),
            );
        }
    }
    out
}

fn p3_l1_transition_allowed(old: &str, new: &str, win: bool) -> bool {
    P3_L1_TRANSITIONS.contains(&(old, new, win))
}

/// 由 Rust 自己的分数重算出的某玩家新旧标签
#[derive(Debug, Clone, Copy, PartialEq)]
struct RecomputedLabels {
    old: VerdictLabel,
    new: VerdictLabel,
    win: bool,
}

/// 从 `scoringInputs` 与 `scores` 两个根重建 `pid` 的 `LabelInput`，重算 TS 原判定与 P3-L1 新判定（阈值取入库数据）
fn recompute_labels(roots: &[(&str, &Value)], pid: i64) -> Option<RecomputedLabels> {
    let ctx = root(roots, "scoringInputs")?;
    let queue_id = ctx["queueId"].as_i64()?;
    let has_lanes = ctx["hasLanes"].as_bool()?;
    let players: Vec<PlayerScoringInput> = serde_json::from_value(ctx["players"].clone()).ok()?;
    let scores: Vec<PlayerScore> = serde_json::from_value(root(roots, "scores")?.clone()).ok()?;
    if scores.len() != players.len() {
        return None;
    }
    let i = players.iter().position(|p| p.participant_id == pid)?;
    let (p, s) = (&players[i], &scores[i]);
    if s.participant_id != pid {
        return None;
    }
    let (mut has_mate, mut best, mut worst) = (false, true, true);
    for (j, (q, t)) in players.iter().zip(&scores).enumerate() {
        if j == i || q.team_id != p.team_id {
            continue;
        }
        has_mate = true;
        best &= t.total < s.total;
        worst &= t.total > s.total;
    }
    let has_timeline = p.timeline.is_some();
    let thresholds = lookup_thresholds(
        &PARITY_SCORING_DATA.thresholds,
        queue_id,
        p.position,
        has_lanes,
        has_timeline,
    );
    let li = LabelInput {
        win: p.win,
        total: s.total,
        sub: s.sub,
        thresholds,
        mitigated: s.mitigation.mitigated,
        has_timeline,
        team_best: has_mate && best,
        team_worst: has_mate && worst,
    };
    Some(RecomputedLabels {
        old: decide_label(&li),
        new: decide_label_p3(&li, p.timeline.and_then(|t| t.gold_diff14)),
        win: p.win,
    })
}

/// P3-L1 谓词：本阶段标签 = 按本阶段分数重算的新标签，前一阶段标签 = 重算的旧标签，且转移在清单内
fn p3_l1_new_label(v: &StageValues<'_>) -> bool {
    p3_l1_recomputed(v).is_some()
}

/// 谓词主体：通过时返回（旧, 新, 是否胜方）
fn p3_l1_recomputed(v: &StageValues<'_>) -> Option<(&'static str, &'static str, bool)> {
    let (old, new) = (v.before.as_str()?, v.after.as_str()?);
    let score = parent_of(v.after_roots, v.path)?;
    let r = recompute_labels(v.after_roots, score["participantId"].as_i64()?)?;
    (r.old.as_str() == old && r.new.as_str() == new && p3_l1_transition_allowed(old, new, r.win))
        .then(|| (r.old.as_str(), r.new.as_str(), r.win))
}

/// P3-L1 逐人校验：R_k 里每个人的标签都必须等于按 R_k 自己的分数重算的新标签；不符（含无法重算）记为登记表外差异，
/// 路径 `scores[i].label<未按新规则重算>`，`expected` 为重算值（无法重算为 null）
fn p3_l1_verify(roots: &[(&str, &Value)]) -> Vec<Diff> {
    let mut out = Vec::new();
    // v3 黄金恒有 scores 数组；缺失时不能静默放过逐人校验
    let Some(scores) = root(roots, "scores").and_then(Value::as_array) else {
        push_diff(
            &mut out,
            "scores<未按新规则重算>".to_string(),
            Value::from("array"),
            Value::Null,
        );
        return out;
    };
    for (i, s) in scores.iter().enumerate() {
        let recomputed = s["participantId"]
            .as_i64()
            .and_then(|pid| recompute_labels(roots, pid));
        if recomputed.map(|r| r.new.as_str()) != s["label"].as_str() {
            push_diff(
                &mut out,
                format!("scores[{i}].label<未按新规则重算>"),
                recomputed.map_or(Value::Null, |r| Value::from(r.new.as_str())),
                s["label"].clone(),
            );
        }
    }
    out
}

/// P3-L1 分类：`胜 尽力→碾压` / `败 被连累→甩锅`
fn p3_l1_tag(v: &StageValues<'_>) -> Option<String> {
    let (old, new, win) = p3_l1_recomputed(v)?;
    Some(format!("{} {old}→{new}", if win { "胜" } else { "败" }))
}

/// 分阶段登记的修复，按落地顺序（第 k 项 = R_{k−1} → R_k，开关见 [`fixes_through`]）
pub const STAGED_FIXES: &[StagedFix] = &[StagedFix {
    id: "P3-L1",
    paths: &["scores[*].label"],
    queues: &[],
    when: p3_l1_new_label,
    tag: p3_l1_tag,
    verify: p3_l1_verify,
    ts: "labels.ts decideLabel：Carry → 尽力（胜方 ≥P80）→ 被连累（败方 ≥P70 或本队唯一最高 ≥P40）→ 被爆 → 犯罪 → 缚地灵 → 正常",
    rust: "（谓词直接复用 decide_label_p3 重算，所以它核对的是输入、管线接线与转换清单；规则本身是否正确由 labels::tests 的 P3-L1 单测钉住，含碾压 lane P90 / gd14 ≥1500、尽力 ≥P50、缚地灵 ≤P10 且 ≥P60 的两侧边界。）decide_label_p3：胜方 Carry → 碾压（对线 ≥ 同位置 P90 且 14 分钟对位经济差 ≥ +1500）→ 缚地灵（按条件）→ 正常；\
           败方 甩锅（原被连累）→ 缚地灵（按条件，原为犯罪时保持犯罪）→ 尽力（总分 ≥ 同位置 P50）→ 原判定（被爆 / 犯罪 / 正常）",
    reason: "用户 2026-11-29 决定的新标签体系（规格「P3 附加：新标签体系」）：败方打得不错的玩家缺少正面标签，胜方尽力与 Carry 区分度低。\
             只改标签不改总分，106 条标注一致率（按总分）不受影响；大盘频率由 examples/baseline_dist --freq 对规格表复现",
    test: "labels::tests::should_*_under_p3_l1（规则本身）, labels::tests::should_pin_both_tethered_thresholds_under_p3_l1, parity::tests::should_flag_player_whose_label_failed_to_change_in_stage, score::tests::should_apply_p3_l1_only_when_fix_enabled, \
           parity::tests::should_attribute_label_changes_to_p3_l1_stage, \
           parity::tests::should_recompute_p3_l1_labels_and_reject_tampering, \
           parity::tests::should_allow_only_listed_p3_l1_transitions, \n           parity::tests::should_accept_dominant_only_when_recomputed_from_lane_and_gold_diff, \n           parity::tests::should_not_absorb_wrong_p3_l1_labels_in_stage_report, \n           examples/baseline_dist --freq 与 baseline_build::report::tests",
    affects_score: true,
}, StagedFix {
    id: "P2-F2",
    paths: &[
        "timelineCards[*].text",
        "timelineCards[*].numbers[*]",
        "timelineCards[*].numbers.length",
    ],
    queues: &[],
    when: p2_f2_dead_allies,
    tag: p2_f2_tag,
    verify: p2_f2_verify,
    ts: "death.ts nearestAllyDistance 不看存活：已阵亡队友（帧坐标停在倒地处）也算最近队友，死亡卡写「最近队友约 N 码」",
    rust: "按「等级 × 游戏时间」估算阵亡区间（timeline::respawn），死亡卡「队友」段只看未倒队友：有人先倒时写「最近存活队友约 N 码（K 名队友已先倒）」，\
           有位置的队友都已倒时写「存活队友：无（K 名队友已先倒）」，无人先倒时与旧文本逐字相同。只改卡片文本：阵亡归责（含孤立判定所用的最近队友）\
           不看开关，deaths / metrics / scores 在本阶段的任何变化都是登记表外。阶段逐卡校验按本阶段时间线重算每张死亡卡的队友段，\
           并与 P3-L1 的逐人标签校验叠加（第 k 阶段跑前 k 项登记的 verify）",
    reason: "规格待办 (d)：已倒队友的坐标会让死者看起来「身边有人」，模型读卡时会误以为有队友在场。复活常数经 examples/respawn_check 在真实时间线上核实\
             （违例率 2.6‰ ≤ 10‰）。归责顺序的改动（先判队友先崩、孤立只看未倒队友）2026-11-29 试过：106 条标注 96→95/188（两种模式），\
             用户决定只落卡片文本、归责改动推迟（规格待办 (e)）。affects_score 保持 true：卡片不进评分，但按全局约束仍跑标注闸门（须保持 96/188、0 处标签变化）",
    test: "timeline::respawn::tests（6 例）, timeline::death::tests::should_*_under_p2_f2（3 例）, \
           scoring::death_attribution::tests::should_keep_ts_attribution_order_regardless_of_p2_f2, \
           parity::tests::should_accept_only_ally_segment_changes_in_death_cards, \
           parity::tests::should_reject_score_and_death_changes_in_p2_f2_stage, \
           parity::tests::should_attribute_dead_ally_changes_to_p2_f2_stage, \
           parity::tests::should_flag_death_card_whose_ally_segment_failed_to_change, \
           parity::tests::should_run_earlier_stage_verifies_in_later_stages",
    affects_score: true,
}];

/// 一个阶段的比对结果；`diffs` 的 `expected` / `actual` 分别是前一阶段 / 本阶段的值；
/// `tags` 是登记内差异按 [`StagedFix::tag`] 分类的命中人数
#[derive(Debug, Clone, PartialEq)]
pub struct StageReport {
    pub id: &'static str,
    pub diffs: Vec<Diff>,
    pub tags: std::collections::BTreeMap<String, usize>,
}

/// 一局 Rust 产物的各个根（某一组修复开关下）；`scoring_inputs` 只供阶段谓词重算，不参与比对
#[derive(Debug, Clone)]
struct RustRoots {
    snapshot: Value,
    remapped: Value,
    cards: Value,
    team_context: Value,
    selection: Value,
    deaths: Value,
    metrics: Value,
    scores: Value,
    scoring_inputs: Value,
}

impl RustRoots {
    /// 比对根（与 TS 黄金、或阶段之间）
    fn compared(&self) -> [(&'static str, &Value); 8] {
        [
            ("snapshot", &self.snapshot),
            ("remappedTimeline", &self.remapped),
            ("timelineCards", &self.cards),
            ("teamContext", &self.team_context),
            ("cardSelection", &self.selection),
            ("deaths", &self.deaths),
            ("metrics", &self.metrics),
            ("scores", &self.scores),
        ]
    }

    /// 比对根 + `scoringInputs`（谓词用）
    fn with_context(&self) -> [(&'static str, &Value); 9] {
        let [a, b, c, d, e, f, g, h] = self.compared();
        [
            a,
            b,
            c,
            d,
            e,
            f,
            g,
            h,
            ("scoringInputs", &self.scoring_inputs),
        ]
    }
}

/// 比较两阶段的比对根，差异逐处按 `fix` 判定（`expected` = 前一阶段值，`actual` = 本阶段值）
fn stage_report(
    fix: &'static StagedFix,
    queue_id: i64,
    before: &RustRoots,
    after: &RustRoots,
) -> StageReport {
    let (b_roots, a_roots) = (before.with_context(), after.with_context());
    let mut diffs = Vec::new();
    for ((name, b), (_, a)) in before.compared().iter().zip(after.compared().iter()) {
        diff_json(name, b, a, &mut diffs);
    }
    let mut tags = std::collections::BTreeMap::new();
    for d in &mut diffs {
        let v = StageValues {
            path: &d.path,
            before: &d.expected,
            after: &d.actual,
            before_roots: &b_roots,
            after_roots: &a_roots,
        };
        if fix.covers(queue_id, &v) {
            d.registered = Some(fix.id);
            if let Some(t) = (fix.tag)(&v) {
                *tags.entry(t).or_default() += 1;
            }
        }
    }
    // 修复是累加的：第 k 阶段跑前 k 项登记的 verify（P3-L1 的逐人标签校验在 P2-F2 阶段仍须成立）
    let through = STAGED_FIXES
        .iter()
        .position(|f| f.id == fix.id)
        .map_or(std::slice::from_ref(fix), |k| &STAGED_FIXES[..=k]);
    for f in through {
        diffs.extend((f.verify)(&a_roots));
    }
    StageReport {
        id: fix.id,
        diffs,
        tags,
    }
}

/// 依次打开 [`STAGED_FIXES`]，返回每个阶段的比对结果；`roots_for(stage)` 产出该阶段的 Rust 根
fn run_stages(
    queue_id: i64,
    r0: RustRoots,
    mut roots_for: impl FnMut(usize) -> Result<RustRoots, String>,
) -> Result<Vec<StageReport>, String> {
    let mut stages = Vec::new();
    let mut prev = r0;
    for (k, fix) in STAGED_FIXES.iter().enumerate() {
        let next = roots_for(k + 1)?;
        stages.push(stage_report(fix, queue_id, &prev, &next));
        prev = next;
    }
    Ok(stages)
}

/// 差异示例里该路径的取值是否含个人信息（名字 / puuid），须脱敏后再打印
///
/// 命中规则：路径以 `.name` / `.opponentName` 结尾，或最后一段（去掉下标）含 `Name` / `puuid`（不分大小写）；
/// 或在 `timelineCards` 下且取值可能含卡片文本（死亡卡写玩家名）：`timelineCards` 本身、`.text`、以 `]` 结尾的整元素
pub fn is_sensitive_path(path: &str) -> bool {
    let last = path.rsplit('.').next().unwrap_or(path);
    let last = last.split('[').next().unwrap_or(last).to_lowercase();
    let card_text = path.starts_with("timelineCards")
        && (path == "timelineCards" || path.ends_with(".text") || path.ends_with(']'));
    path.ends_with(".name")
        || path.ends_with(".opponentName")
        || last.contains("name")
        || last.contains("puuid")
        || card_text
}

/// 一处差异；`registered` 为命中的登记编号
#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    pub path: String,
    pub expected: Value,
    pub actual: Value,
    pub registered: Option<&'static str>,
}

/// 一局的比对结果
///
/// - `timeline_cards`: v2 黄金里比对过的 TS 卡片张数；v1 黄金或 TS 无卡片（`null`）时为 `None`
/// - `scores`: v3 黄金里比对过的 TS 评分人数；v1 / v2 黄金为 `None`
/// - `stages`: v3 黄金的分阶段比对结果（按 [`STAGED_FIXES`] 顺序）；v1 / v2 为空
#[derive(Debug, Clone, PartialEq)]
pub struct GoldenReport {
    pub name: String,
    pub diffs: Vec<Diff>,
    pub timeline_cards: Option<usize>,
    pub scores: Option<usize>,
    pub stages: Vec<StageReport>,
}

impl GoldenReport {
    /// 登记表外的差异（含各阶段里未命中该阶段登记的差异）
    pub fn unregistered(&self) -> impl Iterator<Item = &Diff> + '_ {
        self.diffs
            .iter()
            .chain(self.stages.iter().flat_map(|s| s.diffs.iter()))
            .filter(|d| d.registered.is_none())
    }
}

/// 把路径里的数组下标归一成 `[*]`：`players[3].kda` → `players[*].kda`
pub fn normalize_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut in_index = false;
    for ch in path.chars() {
        match ch {
            '[' => {
                in_index = true;
                out.push_str("[*");
            }
            ']' => {
                in_index = false;
                out.push(']');
            }
            _ if in_index => {}
            _ => out.push(ch),
        }
    }
    out
}

/// 登记路径匹配：归一化后相等，或模式以 `**` 结尾且为前缀。
///
/// 前缀必须落在路径段边界上：前缀以 `.` 结尾直接算；以 `]` 结尾时，其后须是结尾、`.` 或 `[`。
/// 因此 `snapshot.players**` 这种写法永远匹配不到 `snapshot.playersX`（并且
/// [`validate_pattern`] 也会拒绝它）。
pub fn path_matches(pattern: &str, path: &str) -> bool {
    let normalized = normalize_path(path);
    match pattern.strip_suffix("**") {
        Some(prefix) => match normalized.strip_prefix(prefix) {
            Some(rest) => {
                (prefix.ends_with('.') || prefix.ends_with(']'))
                    && (prefix.ends_with('.')
                        || rest.is_empty()
                        || rest.starts_with('.')
                        || rest.starts_with('['))
            }
            None => false,
        },
        None => normalized == pattern,
    }
}

/// 校验一条登记路径模式，防止写得过宽把真正的移植错误吞掉。
///
/// 规则：不能为空；`**` 只能出现在结尾一次，且紧跟在 `.` 或 `]` 之后；
/// `**` 之前的固定前缀至少 2 段（`snapshot.**` 太宽，须写成 `snapshot.players[*].**` 这类）。
///
/// # 错误
/// 返回违反的规则说明
pub fn validate_pattern(pattern: &str) -> Result<(), String> {
    if pattern.trim().is_empty() {
        return Err("模式为空".to_string());
    }
    let Some(idx) = pattern.find("**") else {
        return Ok(());
    };
    if idx + 2 != pattern.len() || pattern[..idx].contains("**") {
        return Err(format!("{pattern}: `**` 只能出现在模式结尾"));
    }
    let prefix = &pattern[..idx];
    if prefix.is_empty() {
        return Err(format!("{pattern}: `**` 前缀为空"));
    }
    if !(prefix.ends_with('.') || prefix.ends_with(']')) {
        return Err(format!("{pattern}: `**` 必须紧跟在 `.` 或 `]` 之后"));
    }
    let segments = prefix
        .trim_end_matches('.')
        .split('.')
        .filter(|s| !s.is_empty())
        .count();
    if segments < 2 {
        return Err(format!("{pattern}: `**` 前的固定前缀不足 2 段，范围过宽"));
    }
    Ok(())
}

/// 在给定登记表里找放行 `queue_id` 局 `path` 处取值为 `values` 的差异的条目（测试可传自建表）
pub fn find_expected_in(
    registry: &'static [ExpectedDiff],
    path: &str,
    queue_id: i64,
    values: &DiffValues<'_>,
) -> Option<&'static ExpectedDiff> {
    registry.iter().find(|d| d.covers(path, queue_id, values))
}

/// 记一处差异；是否命中登记表由 [`check_golden`] 按本局队列统一判定
fn push_diff(out: &mut Vec<Diff>, path: String, expected: Value, actual: Value) {
    out.push(Diff {
        path,
        expected,
        actual,
        registered: None,
    });
}

/// 递归比较两段 JSON，差异追加到 `out`（规则见模块文档；此处 `registered` 一律为 `None`）
pub fn diff_json(path: &str, expected: &Value, actual: &Value, out: &mut Vec<Diff>) {
    match (expected, actual) {
        (Value::Number(e), Value::Number(a)) => {
            let e = e.as_f64().unwrap_or(f64::NAN);
            let a = a.as_f64().unwrap_or(f64::NAN);
            let same = (e - a).abs() <= NUM_TOLERANCE;
            if !same {
                push_diff(out, path.to_string(), expected.clone(), actual.clone());
            }
        }
        (Value::Object(e), Value::Object(a)) => {
            let keys: BTreeSet<&String> = e.keys().chain(a.keys()).collect();
            for k in keys {
                diff_json(
                    &format!("{path}.{k}"),
                    e.get(k).unwrap_or(&Value::Null),
                    a.get(k).unwrap_or(&Value::Null),
                    out,
                );
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                push_diff(
                    out,
                    format!("{path}.length"),
                    Value::from(e.len()),
                    Value::from(a.len()),
                );
                return;
            }
            for (i, (ev, av)) in e.iter().zip(a).enumerate() {
                diff_json(&format!("{path}[{i}]"), ev, av, out);
            }
        }
        _ => {
            if expected != actual {
                push_diff(out, path.to_string(), expected.clone(), actual.clone());
            }
        }
    }
}

/// v2 `expected.cardSelection` 的 Rust 侧：整局选卡 id、每名玩家的单人选卡 id（键为 pid 字符串）
fn card_selection_value(cards: &[TimelineCard], pids: &[i64]) -> Value {
    let ids =
        |list: Vec<&TimelineCard>| -> Value { list.into_iter().map(|c| c.id.clone()).collect() };
    let mut players = serde_json::Map::new();
    for &pid in pids {
        players.insert(
            pid.to_string(),
            ids(select_cards(cards, ReviewMode::Player, Some(pid))),
        );
    }
    json!({
        "overview": ids(select_cards(cards, ReviewMode::Overview, None)),
        "players": players,
    })
}

/// `{ "<id>": "<名>" }` → id→名表（英雄名与技能名同形）
fn parse_name_map(label: &str, v: &Value) -> Result<HashMap<i64, String>, String> {
    let Some(map) = v.as_object() else {
        return Ok(HashMap::new());
    };
    map.iter()
        .map(|(k, name)| {
            let id = k
                .parse::<i64>()
                .map_err(|e| format!("{label} 键 {k} 不是数字: {e}"))?;
            Ok((id, name.as_str().unwrap_or_default().to_string()))
        })
        .collect()
}

/// 对一份黄金跑 Rust 并比对，按 `kind` 分派到 [`check_lcu_golden`] / [`check_sgp_golden`]。
///
/// # 错误
/// 版本不在 [`MIN_GOLDEN_VERSION`]..=[`GOLDEN_VERSION`]、kind 未知、缺该版本应有的键、输入解析失败
pub fn check_golden(golden: &Value) -> Result<GoldenReport, String> {
    let name = golden["name"].as_str().unwrap_or("?").to_string();
    let version = golden["version"].as_u64().unwrap_or(0);
    if !(MIN_GOLDEN_VERSION..=GOLDEN_VERSION).contains(&version) {
        return Err(format!(
            "{name}: 黄金版本 {version} 不在 {MIN_GOLDEN_VERSION}..={GOLDEN_VERSION} 内，请重新生成"
        ));
    }
    match golden["kind"].as_str() {
        Some("lcu") => check_lcu_golden(golden, name, version),
        Some("sgp") => check_sgp_golden(golden, name, version),
        _ => Err(format!("{name}: 不支持的 kind {}", golden["kind"])),
    }
}

/// `expected` 缺 `keys` 中任一键即报错
fn require_keys(expected: &Value, keys: &[&str], name: &str, version: u64) -> Result<(), String> {
    match keys.iter().find(|k| expected.get(**k).is_none()) {
        Some(key) => Err(format!("{name}: v{version} 黄金缺 expected.{key}")),
        None => Ok(()),
    }
}

/// 序列化 Rust 产物；失败信息带黄金名与产物名
fn to_json<T: serde::Serialize>(name: &str, what: &str, v: &T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| format!("{name}: {what}序列化失败: {e}"))
}

/// LCU 黄金 → (中立输入, 快照)；名称表完全取自黄金，`me_puuid` 取战绩查询对象
fn lcu_input_and_snapshot(
    golden: &Value,
    name: &str,
) -> Result<(MatchInput, MatchSnapshot), String> {
    let input = &golden["input"];
    let game: LcuGame = serde_json::from_value(input["game"].clone())
        .map_err(|e| format!("{name}: input.game 解析失败: {e}"))?;
    let slim: Option<SlimTimeline> = serde_json::from_value(input["slim"].clone())
        .map_err(|e| format!("{name}: input.slim 解析失败: {e}"))?;
    let fallback = input["spellFallback"]
        .as_str()
        .ok_or_else(|| format!("{name}: input.spellFallback 缺失"))?
        .to_string();
    let names = NameTable::with_spells(
        parse_name_map("championNames", &input["championNames"])?,
        parse_name_map("spellNames", &input["spellNames"])?,
        fallback,
    );
    let match_input = from_lcu(&game, slim.as_ref(), &names, game.queried_puuid());
    let snap = build_snapshot(&match_input);
    Ok((match_input, snap))
}

/// 某组修复开关下的 LCU Rust 根；`version` < 2 / < 3 时对应段为 `null`
fn lcu_rust_roots(
    match_input: &MatchInput,
    snap: &MatchSnapshot,
    version: u64,
    fixes: Fixes,
    name: &str,
) -> Result<RustRoots, String> {
    let snap_tl = build_snapshot_timeline_with(match_input, snap, fixes);
    let mut r = RustRoots {
        snapshot: to_json(name, "快照", snap)?,
        remapped: to_json(name, "时间线", &match_input.timeline)?,
        cards: Value::Null,
        team_context: Value::Null,
        selection: Value::Null,
        deaths: Value::Null,
        metrics: Value::Null,
        scores: Value::Null,
        scoring_inputs: Value::Null,
    };
    if version >= 2 {
        if let Some(t) = &snap_tl {
            let pids: Vec<i64> = snap.players.iter().map(|p| p.participant_id).collect();
            r.cards = to_json(name, "卡片", &t.cards)?;
            r.team_context = to_json(name, "队伍上下文", &t.team_context)?;
            r.selection = card_selection_value(&t.cards, &pids);
        }
    }
    if version >= 3 {
        if let Some(t) = &snap_tl {
            r.deaths = to_json(name, "阵亡归责", &t.deaths)?;
            r.metrics = to_json(name, "时间线指标", &t.metrics)?;
        }
        let scores = score_snapshot_with(snap, snap_tl.as_ref(), &PARITY_SCORING_DATA, fixes);
        r.scores = to_json(name, "评分", &scores)?;
        r.scoring_inputs = json!({
            "queueId": snap.queue_id,
            "hasLanes": snap.mode_context.has_lanes,
            "players": to_json(name, "打分输入", &snapshot_scoring_inputs(snap, snap_tl.as_ref()))?,
        });
    }
    Ok(r)
}

/// 某组修复开关下的 SGP Rust 根（只有 P3 段与 `scoringInputs`）
fn sgp_rust_roots(
    summary: &SgpSummary,
    slim: Option<&SlimTimeline>,
    fixes: Fixes,
    name: &str,
) -> Result<RustRoots, String> {
    let s = scoring_inputs_from_summary(summary, slim);
    let has_lanes = LANED_QUEUES.contains(&summary.queue_id);
    let ctx = ScoringContext {
        queue_id: summary.queue_id,
        has_lanes,
    };
    Ok(RustRoots {
        snapshot: Value::Null,
        remapped: Value::Null,
        cards: Value::Null,
        team_context: Value::Null,
        selection: Value::Null,
        deaths: to_json(name, "阵亡归责", &s.deaths)?,
        metrics: to_json(name, "时间线指标", &s.metrics)?,
        scores: to_json(
            name,
            "评分",
            &score_players_with(&s.inputs, ctx, &PARITY_SCORING_DATA, fixes),
        )?,
        scoring_inputs: json!({
            "queueId": summary.queue_id,
            "hasLanes": has_lanes,
            "players": to_json(name, "打分输入", &s.inputs)?,
        }),
    })
}

/// LCU 黄金：`from_lcu` → `build_snapshot` 对 `expected.snapshot`，`MatchInput.timeline`（Rust remap 结果）对
/// `expected.remappedTimeline`；v2 起用 `build_snapshot_timeline` 对卡片三段（Rust 返回 `None` 时三者按 `null` 比）；
/// v3 起再对 `deaths` / `metrics`（同上按 `null` 比）与 `scores`（[`score_snapshot_with`]，入库基准）。
/// 这些都是 R₀（[`fixes_through`]`(0)` = 全部分阶段修复关闭）；v3 之后再跑分阶段（[`run_stages`]）。
/// 名称表完全取自黄金（`championNames` / `spellNames` / `spellFallback`）；`me_puuid` 取输入里的战绩查询对象
/// （[`LcuGame::queried_puuid`]），不看 TS 结果，所以 isMe 的任何分歧都会以登记表外差异暴露。
fn check_lcu_golden(golden: &Value, name: String, version: u64) -> Result<GoldenReport, String> {
    let expected = &golden["expected"];
    if version >= 2 {
        require_keys(expected, &P2_KEYS, &name, version)?;
    }
    if version >= 3 {
        require_keys(expected, &P3_KEYS, &name, version)?;
    }
    let (match_input, snap) = lcu_input_and_snapshot(golden, &name)?;
    let queue_id = match_input.queue_id;
    // R₀：全部分阶段修复关闭，与 TS 比
    let r0 = lcu_rust_roots(&match_input, &snap, version, fixes_through(0), &name)?;

    // TS 侧的 P1 根，供谓词要求两侧一致
    let expected_p1_roots = [
        ("snapshot", &expected["snapshot"]),
        ("remappedTimeline", &expected["remappedTimeline"]),
    ];
    let mut diffs = Vec::new();
    diff_json("snapshot", &expected["snapshot"], &r0.snapshot, &mut diffs);
    diff_json(
        "remappedTimeline",
        &expected["remappedTimeline"],
        &r0.remapped,
        &mut diffs,
    );

    // P2（v2 起）：卡片、队伍上下文、选卡；Rust 无时间线段时三者都是 null，对应 TS 的 null
    // TS 卡片（经 P2-F1 预处理后）：谓词按下标对照同一张卡
    let mut expected_cards = Value::Null;
    let mut timeline_cards = None;
    if version >= 2 {
        timeline_cards = expected["timelineCards"].as_array().map(Vec::len);
        // P2-F1：先摘掉 TS 给 remap 失配玩家出的全 0 视野卡（每张记一处差异），再逐张比对
        expected_cards = expected["timelineCards"].clone();
        let mut expected_selection = expected["cardSelection"].clone();
        let p1_roots = [
            ("snapshot", &r0.snapshot),
            ("remappedTimeline", &r0.remapped),
        ];
        diffs.extend(
            strip_p2_f1_cards(
                &mut expected_cards,
                &mut expected_selection,
                &expected_p1_roots,
                &p1_roots,
            )
            .map_err(|e| format!("{name}: {e}"))?,
        );
        diff_json("timelineCards", &expected_cards, &r0.cards, &mut diffs);
        diff_json(
            "teamContext",
            &expected["teamContext"],
            &r0.team_context,
            &mut diffs,
        );
        diff_json(
            "cardSelection",
            &expected_selection,
            &r0.selection,
            &mut diffs,
        );
    }

    // P3（v3 起）：阵亡归责、时间线指标（无时间线段时为 null）、评分（恒为数组）
    let mut scores_compared = None;
    if version >= 3 {
        scores_compared = expected["scores"].as_array().map(Vec::len);
        diff_json("deaths", &expected["deaths"], &r0.deaths, &mut diffs);
        diff_json("metrics", &expected["metrics"], &r0.metrics, &mut diffs);
        diff_json("scores", &expected["scores"], &r0.scores, &mut diffs);
    }

    let roots = r0.compared();
    for d in &mut diffs {
        let values = DiffValues {
            expected: &d.expected,
            actual: &d.actual,
            actual_parent: parent_of(&roots, &d.path),
            cards: card_pair(&expected_cards, &r0.cards, &d.path),
            expected_roots: &expected_p1_roots,
            actual_roots: &roots,
        };
        d.registered = find_expected_in(EXPECTED_DIFFS, &d.path, queue_id, &values).map(|e| e.id);
    }

    // 分阶段修复（v3 起）
    let stages = if version >= 3 {
        run_stages(queue_id, r0.clone(), |stage| {
            lcu_rust_roots(&match_input, &snap, version, fixes_through(stage), &name)
        })?
    } else {
        Vec::new()
    };
    Ok(GoldenReport {
        name,
        diffs,
        timeline_cards,
        scores: scores_compared,
        stages,
    })
}

/// SGP 评分黄金（只有 v3）：`input.summary` + `input.slim` 经 [`scoring_inputs_from_summary`] 打分
/// （入库基准，`hasLanes` 按 [`LANED_QUEUES`]），对 `deaths` / `metrics` / `scores`（R₀）；登记表按 SUMMARY 的队列查，再跑分阶段
fn check_sgp_golden(golden: &Value, name: String, version: u64) -> Result<GoldenReport, String> {
    if version < 3 {
        return Err(format!("{name}: sgp 黄金至少 v3（实际 v{version}）"));
    }
    let expected = &golden["expected"];
    require_keys(expected, &P3_KEYS, &name, version)?;
    let summary: SgpSummary = serde_json::from_value(golden["input"]["summary"].clone())
        .map_err(|e| format!("{name}: input.summary 解析失败: {e}"))?;
    let slim: Option<SlimTimeline> = serde_json::from_value(golden["input"]["slim"].clone())
        .map_err(|e| format!("{name}: input.slim 解析失败: {e}"))?;
    let r0 = sgp_rust_roots(&summary, slim.as_ref(), fixes_through(0), &name)?;
    let mut diffs = Vec::new();
    diff_json("deaths", &expected["deaths"], &r0.deaths, &mut diffs);
    diff_json("metrics", &expected["metrics"], &r0.metrics, &mut diffs);
    diff_json("scores", &expected["scores"], &r0.scores, &mut diffs);
    let roots = r0.compared();
    for d in &mut diffs {
        let values = DiffValues {
            expected: &d.expected,
            actual: &d.actual,
            actual_parent: parent_of(&roots, &d.path),
            cards: None,
            expected_roots: &[],
            actual_roots: &roots,
        };
        d.registered =
            find_expected_in(EXPECTED_DIFFS, &d.path, summary.queue_id, &values).map(|e| e.id);
    }
    let stages = run_stages(summary.queue_id, r0.clone(), |stage| {
        sgp_rust_roots(&summary, slim.as_ref(), fixes_through(stage), &name)
    })?;
    Ok(GoldenReport {
        name,
        diffs,
        timeline_cards: None,
        scores: expected["scores"].as_array().map(Vec::len),
        stages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GOLDEN_A: &str = include_str!("../../tests/fixtures/parity/regression-a.golden.json");
    const GOLDEN_B: &str = include_str!("../../tests/fixtures/parity/regression-b.golden.json");
    /// 回归局 A 的变体（`game.queueId` 420 → 400），TS 实生成
    const GOLDEN_A_Q400: &str =
        include_str!("../../tests/fixtures/parity/regression-a-q400.golden.json");
    /// 回归局 A 的变体（gameDetail 身份：pid 3 删 tagLine；pid 7 删 gameName/tagLine、
    /// 加 summonerName；pid 8 名字全删），TS 实生成
    const GOLDEN_A_NAMES: &str =
        include_str!("../../tests/fixtures/parity/regression-a-missing-names.golden.json");
    /// 回归局 A 的 app 形状变体：经 app `Game` serde 往返（与本人语料同形，名字字段是 String），
    /// 再把 gameDetail 身份 pid 3 的 tagLine、pid 7 的 gameName/tagLine（另设 summonerName）、
    /// pid 8 的 gameName/summonerName 置为空串，TS 实生成
    const GOLDEN_A_APP_NAMES: &str =
        include_str!("../../tests/fixtures/parity/regression-a-app-blank-names.golden.json");
    /// 回归局 A 的 remap 失配变体：DETAILS 侧（`input.slim.participants`）LCU pid 7 那人的 puuid
    /// 改成名册里没有的值，其帧被丢、事件记成 0，TS 实生成（P2-F1）
    const GOLDEN_A_REMAP_MISS: &str =
        include_str!("../../tests/fixtures/parity/regression-a-remap-miss.golden.json");
    /// 由回归局 A 合成的 SGP 评分黄金（SUMMARY 取 LCU 终局字段、分路取 TS 快照分路，slim 取 remap 后时间线），TS 实生成
    const GOLDEN_A_SGP: &str =
        include_str!("../../tests/fixtures/parity/regression-a-sgp.golden.json");
    /// 回归局 A 去掉时间线（slim: null）的 LCU 黄金，覆盖无时间线评分分支（`|notl` 阈值、P20 罪行截断、deaths/timeline 为 None），TS 实生成
    const GOLDEN_A_NOTL: &str =
        include_str!("../../tests/fixtures/parity/regression-a-notl.golden.json");
    /// 回归局 A 的无时间线 SGP 评分黄金（slim: null），TS 实生成
    const GOLDEN_A_SGP_NOTL: &str =
        include_str!("../../tests/fixtures/parity/regression-a-sgp-notl.golden.json");

    fn diffs(expected: Value, actual: Value) -> Vec<Diff> {
        let mut out = Vec::new();
        diff_json("root", &expected, &actual, &mut out);
        out
    }

    #[test]
    fn should_redact_name_and_puuid_paths_only() {
        for p in [
            "snapshot.players[3].name",
            "snapshot.teams[0].players[1].vsLaneOpponent.opponentName",
            "snapshot.players[0].summonerName",
            "snapshot.players[0].puuid",
            "snapshot.me.PUUID",
            "snapshot.currentPlayerKey.gameName",
        ] {
            assert!(is_sensitive_path(p), "{p} 应脱敏");
        }
        for p in [
            "snapshot.players[3].teamPosition",
            "snapshot.players[0].kills",
            "snapshot.players[0].controlWardsPlaced",
        ] {
            assert!(!is_sensitive_path(p), "{p} 不应脱敏");
        }
    }

    #[test]
    fn should_treat_missing_key_as_null() {
        assert!(diffs(json!({ "a": 1, "b": null }), json!({ "a": 1 })).is_empty());
        assert!(diffs(json!({ "a": 1 }), json!({ "a": 1, "c": null })).is_empty());
        let d = diffs(json!({ "a": 1 }), json!({ "a": 1, "c": 2 }));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].path, "root.c");
    }

    #[test]
    fn should_tolerate_tiny_float_noise_only() {
        assert!(diffs(json!({ "x": 1.0 }), json!({ "x": 1.0 + 1e-10 })).is_empty());
        assert!(diffs(json!({ "x": 6 }), json!({ "x": 6.0 })).is_empty());
        assert_eq!(
            diffs(json!({ "x": 1.0 }), json!({ "x": 1.000001 })).len(),
            1
        );
    }

    #[test]
    fn should_flag_string_bool_and_order_differences() {
        assert_eq!(diffs(json!("胜方"), json!("败方")).len(), 1);
        assert_eq!(diffs(json!(true), json!(false)).len(), 1);
        let d = diffs(json!([1, 2]), json!([2, 1]));
        let paths: Vec<&str> = d.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(paths, vec!["root[0]", "root[1]"]);
        assert_eq!(diffs(json!(1), json!("1")).len(), 1);
    }

    #[test]
    fn should_flag_array_length_mismatch_once() {
        let d = diffs(json!({ "xs": [1, 2, 3] }), json!({ "xs": [1, 2] }));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].path, "root.xs.length");
        assert_eq!(d[0].expected, json!(3));
        assert_eq!(d[0].actual, json!(2));
    }

    #[test]
    fn should_normalize_indices_and_match_patterns() {
        assert_eq!(
            normalize_path("snapshot.players[3].kda"),
            "snapshot.players[*].kda"
        );
        assert_eq!(
            normalize_path("snapshot.teams[1].players[12].perks.primary"),
            "snapshot.teams[*].players[*].perks.primary"
        );
        assert!(path_matches(
            "snapshot.players[*].kda",
            "snapshot.players[0].kda"
        ));
        assert!(!path_matches(
            "snapshot.players[*].kda",
            "snapshot.players[0].kdaDiff"
        ));
        assert!(path_matches(
            "snapshot.players[*].**",
            "snapshot.players[4].multiKills.double"
        ));
        assert!(!path_matches(
            "snapshot.players[*].**",
            "snapshot.teams[0].result"
        ));
    }

    /// 无父对象的取值（自建表测试用）
    fn vals<'a>(expected: &'a Value, actual: &'a Value) -> DiffValues<'a> {
        DiffValues {
            expected,
            actual,
            actual_parent: None,
            cards: None,
            expected_roots: &[],
            actual_roots: &[],
        }
    }

    #[test]
    fn should_find_registered_diff_in_custom_registry() {
        const REGISTRY: &[ExpectedDiff] = &[ExpectedDiff {
            id: "T-1",
            paths: &[
                "snapshot.players[*].kda",
                "snapshot.teams[*].players[*].kda",
            ],
            queues: &[],
            when: None,
            ts: "ts",
            rust: "rust",
            reason: "测试",
            test: "should_find_registered_diff_in_custom_registry",
            affects_score: false,
        }];
        let (e, a) = (json!(1), json!(2));
        let find =
            |path: &str, q: i64| find_expected_in(REGISTRY, path, q, &vals(&e, &a)).map(|d| d.id);
        assert_eq!(find("snapshot.players[7].kda", 420), Some("T-1"));
        assert_eq!(find("snapshot.teams[1].players[2].kda", 450), Some("T-1"));
        assert!(find("snapshot.players[7].gold", 420).is_none());
    }

    #[test]
    fn should_only_cover_listed_queues() {
        const REGISTRY: &[ExpectedDiff] = &[ExpectedDiff {
            id: "T-2",
            paths: &["snapshot.modeContext.hasLanes"],
            queues: &[400],
            when: None,
            ts: "ts",
            rust: "rust",
            reason: "测试",
            test: "should_only_cover_listed_queues",
            affects_score: false,
        }];
        let (f, t) = (json!(false), json!(true));
        let path = "snapshot.modeContext.hasLanes";
        assert!(find_expected_in(REGISTRY, path, 400, &vals(&f, &t)).is_some());
        assert!(find_expected_in(REGISTRY, path, 420, &vals(&f, &t)).is_none());
    }

    #[test]
    fn should_not_register_when_value_predicate_fails() {
        fn ts_is_zero(v: &DiffValues<'_>) -> bool {
            v.expected.as_f64() == Some(0.0)
        }
        const REGISTRY: &[ExpectedDiff] = &[ExpectedDiff {
            id: "T-3",
            paths: &["snapshot.players[*].kda"],
            queues: &[],
            when: Some(ts_is_zero),
            ts: "ts",
            rust: "rust",
            reason: "测试",
            test: "should_not_register_when_value_predicate_fails",
            affects_score: false,
        }];
        let path = "snapshot.players[0].kda";
        let (zero, two, three) = (json!(0), json!(2), json!(3));
        assert!(find_expected_in(REGISTRY, path, 420, &vals(&zero, &three)).is_some());
        assert!(find_expected_in(REGISTRY, path, 420, &vals(&two, &three)).is_none());
    }

    /// 用真实登记表判一处差异；`parent` 为 Rust 输出里该字段所在对象
    fn registered_as(
        path: &str,
        e: Value,
        a: Value,
        parent: Option<Value>,
    ) -> Option<&'static str> {
        let values = DiffValues {
            expected: &e,
            actual: &a,
            actual_parent: parent.as_ref(),
            cards: None,
            expected_roots: &[],
            actual_roots: &[],
        };
        find_expected_in(EXPECTED_DIFFS, path, 420, &values).map(|d| d.id)
    }

    #[test]
    fn should_require_control_wards_to_match_rust_vision_wards_bought() {
        let cw = "snapshot.players[1].controlWardsPlaced";
        let player =
            |vwb: Value| Some(json!({ "controlWardsPlaced": 3, "visionWardsBought": vwb }));
        assert_eq!(
            registered_as(cw, json!(0), json!(3), player(json!(3))),
            Some("P1-F3")
        );
        assert_eq!(
            registered_as(cw, Value::Null, json!(3), player(json!(3))),
            Some("P1-F3")
        );
        // Rust 值与同一玩家的 visionWardsBought 不等 → 登记表外
        assert_eq!(
            registered_as(cw, json!(0), json!(3), player(json!(4))),
            None
        );
        assert_eq!(
            registered_as(cw, json!(0), json!(3), player(Value::Null)),
            None
        );
        assert_eq!(registered_as(cw, json!(0), json!(3), None), None);
        // TS 不是 0 / null，或 Rust 不是数字 → 登记表外
        assert_eq!(
            registered_as(cw, json!(2), json!(3), player(json!(3))),
            None
        );
        assert_eq!(
            registered_as(cw, json!(0), Value::Null, player(Value::Null)),
            None
        );
    }

    #[test]
    fn should_accept_only_rule_shaped_display_name_fallbacks() {
        for path in [
            "snapshot.teams[0].players[1].name",
            "snapshot.players[2].vsLaneOpponent.opponentName",
        ] {
            let f4 = |e: &str, a: &str| registered_as(path, json!(e), json!(a), None);
            // g# / g#undefined → Rust 恰为 g
            assert_eq!(f4("丙#", "丙"), Some("P1-F4"));
            assert_eq!(f4("甲#undefined", "甲"), Some("P1-F4"));
            // #… / undefined#… → summonerName / 未知玩家（无 # 无 undefined）
            assert_eq!(f4("#", "未知玩家"), Some("P1-F4"));
            assert_eq!(f4("#9", "旧召唤师名"), Some("P1-F4"));
            assert_eq!(f4("undefined#undefined", "未知玩家"), Some("P1-F4"));
            assert_eq!(f4("undefined#9", "旧名"), Some("P1-F4"));
            // Rust 值不对
            assert_eq!(f4("丙#", "丁"), None);
            assert_eq!(f4("甲#undefined", "甲#undefined"), None);
            // Rust 值带 # / undefined
            assert_eq!(f4("#9", "某#9"), None);
            assert_eq!(f4("undefined#undefined", "undefined"), None);
            // 真实名字里含 undefined，不是缺字段
            assert_eq!(f4("myundefined#1", "myundefined"), None);
            assert_eq!(f4("甲#undefinedX", "甲"), None);
            // 两段都齐全的普通改名
            assert_eq!(f4("甲#1", "乙#1"), None);
            assert_eq!(f4("甲#1", "甲"), None);
        }
    }

    #[test]
    fn should_resolve_parent_of_diff_path() {
        let snap = json!({ "players": [{ "a": 1 }, { "a": 2, "o": { "b": 3 } }] });
        let tl = json!({ "frames": [] });
        let roots = [("snapshot", &snap), ("remappedTimeline", &tl)];
        assert_eq!(
            parent_of(&roots, "snapshot.players[1].a"),
            Some(&snap["players"][1])
        );
        assert_eq!(
            parent_of(&roots, "snapshot.players[1].o.b"),
            Some(&snap["players"][1]["o"])
        );
        assert_eq!(
            parent_of(&roots, "remappedTimeline.frames.length"),
            Some(&tl["frames"])
        );
        assert_eq!(parent_of(&roots, "snapshot.players[9].a"), None);
        assert_eq!(parent_of(&roots, "other.x"), None);
    }

    #[test]
    fn should_flag_control_ward_mutation_outside_predicate() {
        let paths = mutated_paths(|e| {
            e["snapshot"]["players"][1]["controlWardsPlaced"] = Value::from(7);
        });
        assert_eq!(paths, vec!["snapshot.players[1].controlWardsPlaced"]);
    }

    #[test]
    fn should_keep_registry_entries_complete_and_unique() {
        let mut ids = std::collections::HashSet::new();
        for d in EXPECTED_DIFFS {
            assert!(ids.insert(d.id), "登记编号重复: {}", d.id);
            assert!(!d.paths.is_empty(), "{} 没有登记路径", d.id);
            for (field, v) in [
                ("ts", d.ts),
                ("rust", d.rust),
                ("reason", d.reason),
                ("test", d.test),
            ] {
                assert!(!v.trim().is_empty(), "{} 的 {field} 为空", d.id);
                // 续行漏写 `\` 时，下一行的缩进会原样嵌进字符串
                assert!(!v.contains("  "), "{} 的 {field} 含连续空白: {v}", d.id);
            }
        }
    }

    #[test]
    fn should_validate_registry_patterns() {
        for d in EXPECTED_DIFFS {
            for p in d.paths {
                validate_pattern(p).unwrap_or_else(|e| panic!("{} 的路径 {p} 非法: {e}", d.id));
            }
        }
    }

    #[test]
    fn should_accept_good_and_reject_bad_patterns() {
        for good in [
            "snapshot.players[*].kda",
            "snapshot.players[*].**",
            "snapshot.modeContext.**",
            "remappedTimeline.frames[*].**",
        ] {
            assert!(validate_pattern(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "**",
            ".**",
            "snapshot.**",
            "snapshot**",
            "snapshot.players**",
            "snapshot.players[*]**x",
            "snapshot.**.kda",
            "a.b.****",
        ] {
            assert!(validate_pattern(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn should_not_match_across_segment_boundary() {
        assert!(!path_matches("snapshot.players**", "snapshot.playersX"));
        assert!(!path_matches(
            "snapshot.players[*]**",
            "snapshot.players[0]X"
        ));
        assert!(path_matches(
            "snapshot.players[*]**",
            "snapshot.players[0].kda"
        ));
    }

    fn mutated_paths(mutate: impl FnOnce(&mut Value)) -> Vec<String> {
        let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        mutate(&mut golden["expected"]);
        let report = check_golden(&golden).unwrap();
        report.unregistered().map(|d| d.path.clone()).collect()
    }

    #[test]
    fn should_detect_remapped_timeline_mutations() {
        let paths = mutated_paths(|e| {
            let g = &mut e["remappedTimeline"]["frames"][1]["players"][0]["totalGold"];
            *g = Value::from(g.as_f64().unwrap() + 1.0);
        });
        assert_eq!(
            paths,
            vec!["remappedTimeline.frames[1].players[0].totalGold"]
        );

        let paths = mutated_paths(|e| {
            e["remappedTimeline"]["events"]
                .as_array_mut()
                .unwrap()
                .pop();
        });
        assert_eq!(paths, vec!["remappedTimeline.events.length"]);
    }

    #[test]
    fn should_flag_flipped_is_me_as_unregistered() {
        for idx in [0usize, 3] {
            let paths = mutated_paths(|e| {
                let v = &mut e["snapshot"]["players"][idx]["isMe"];
                *v = Value::Bool(!v.as_bool().unwrap());
            });
            assert_eq!(paths, vec![format!("snapshot.players[{idx}].isMe")]);
        }
    }

    #[test]
    fn should_derive_me_puuid_from_queried_player_not_ts_output() {
        let golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let game: LcuGame = serde_json::from_value(golden["input"]["game"].clone()).unwrap();
        let me = game.queried_puuid().expect("回归局 A 顶层身份有 puuid");
        let input = from_lcu(&game, None, &NameTable::default(), Some(me));
        let me_pids: Vec<i64> = input
            .players
            .iter()
            .filter(|p| p.is_me)
            .map(|p| p.participant_id)
            .collect();
        assert_eq!(me_pids, vec![4]);
    }

    #[test]
    fn should_detect_removed_snapshot_player_key() {
        let paths = mutated_paths(|e| {
            e["snapshot"]["players"][0]
                .as_object_mut()
                .unwrap()
                .remove("kda");
        });
        assert_eq!(paths, vec!["snapshot.players[0].kda"]);
    }

    #[test]
    fn should_detect_swapped_snapshot_players() {
        let paths = mutated_paths(|e| e["snapshot"]["players"].as_array_mut().unwrap().swap(0, 1));
        assert!(
            paths.iter().any(|p| p.starts_with("snapshot.players[0].")),
            "{paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.starts_with("snapshot.players[1].")),
            "{paths:?}"
        );
        assert!(
            paths.iter().all(|p| p.starts_with("snapshot.players[")),
            "{paths:?}"
        );
    }

    #[test]
    fn should_detect_extra_array_elements() {
        for key in ["players", "teams"] {
            let paths = mutated_paths(|e| {
                let arr = e["snapshot"][key].as_array_mut().unwrap();
                let first = arr[0].clone();
                arr.push(first);
            });
            assert_eq!(paths, vec![format!("snapshot.{key}.length")]);
        }
    }

    /// v2 黄金 A 的 TS 卡片
    fn golden_a_cards() -> Vec<Value> {
        let g: Value = serde_json::from_str(GOLDEN_A).unwrap();
        g["expected"]["timelineCards"].as_array().unwrap().clone()
    }

    #[test]
    fn should_redact_card_text_paths() {
        for p in [
            "timelineCards[3].text",
            "timelineCards[3]",
            "timelineCards",
            "timelineCards[0].numbers[2]",
        ] {
            assert!(is_sensitive_path(p), "{p} 应脱敏");
        }
        for p in [
            "timelineCards.length",
            "timelineCards[3].minute",
            "timelineCards[3].id",
            "teamContext.4.deaths",
            "cardSelection.players.4[0]",
        ] {
            assert!(!is_sensitive_path(p), "{p} 不应脱敏");
        }
    }

    #[test]
    fn should_detect_card_text_mutation() {
        let paths = mutated_paths(|e| {
            e["timelineCards"][0]["text"] = Value::from("篡改后的卡片");
        });
        assert_eq!(paths, vec!["timelineCards[0].text"]);
    }

    #[test]
    fn should_parse_turn_card_text() {
        let t = "2:00-4:00 经济转折：蓝方领先 200 → 红方领先 2500（红方 +2700）｜期间：击杀 蓝方1:0红方；蓝方推掉红方上路一塔";
        assert_eq!(
            parse_turn_text(t),
            Some(TurnText {
                from: "2:00",
                to: "4:00",
                start: 200,
                end: -2500,
                delta: -2700,
                during: "击杀 蓝方1:0红方；蓝方推掉红方上路一塔",
            })
        );
        assert_eq!(
            parse_turn_text("0:00-2:00 经济转折：持平 → 持平（红方 +0）｜期间：击杀 蓝方0:0红方")
                .map(|x| (x.start, x.end, x.delta)),
            Some((0, 0, 0))
        );
        for bad in [
            "0:00-2:00 经济转折：持平 → 持平（蓝方 +0）｜期间：x",
            "0:00-2:00 经济转折：蓝方领先 0 → 持平（红方 +0）｜期间：x",
            "0:00-2:00 经济转折：持平 → 蓝方领先 2000（蓝方 2000）｜期间：x",
            "0:00-2:00 持平 → 蓝方领先 2000（蓝方 +2000）｜期间：x",
            "0:30 卡莎(某人) 死于下路｜击杀：皇子",
        ] {
            assert_eq!(parse_turn_text(bad), None, "{bad}");
        }
    }

    /// P2-F3 只放行「同一窗口、两侧经济差恰为各自口径在首尾帧上的取值」的转折卡；
    /// Rust 文本由 `build_turn_cards` 实算，TS 文本按 TS 口径（名册外 pid 记红方）手写
    #[test]
    fn should_accept_only_unrostered_gold_shift_in_turn_card() {
        use crate::lcu::api::timeline::{SlimFrame, SlimPlayerFrame};
        use crate::match_analysis::timeline::test_helpers::{input, pf, roster, timeline};
        use crate::match_analysis::timeline::turn::build_turn_cards;

        // 名册 1-10；名册外 pid 11 第 1 分钟起有 500 经济，pid 1 第 2 分钟 2000
        let gold = |g1: i64, g11: i64| {
            let mut players: Vec<SlimPlayerFrame> = (1..=10).map(pf).collect();
            players[0].total_gold = g1;
            players.push(SlimPlayerFrame {
                total_gold: g11,
                ..pf(11)
            });
            players
        };
        let frames: Vec<SlimFrame> = [(0, 0, 0), (60000, 0, 500), (120000, 2000, 500)]
            .into_iter()
            .map(|(timestamp, g1, g11)| SlimFrame {
                timestamp,
                players: gold(g1, g11),
            })
            .collect();
        let tl = timeline(frames, vec![]);
        let rust_cards = build_turn_cards(&input(tl.clone()));
        assert_eq!(rust_cards.len(), 1);
        let rust_text = rust_cards[0].text.clone();
        assert_eq!(
            rust_text,
            "0:00-2:00 经济转折：持平 → 蓝方领先 2000（蓝方 +2000）｜期间：击杀 蓝方0:0红方"
        );
        let snapshot = json!({ "players": roster() });
        let remapped = serde_json::to_value(&tl).unwrap();
        let roots = [("snapshot", &snapshot), ("remappedTimeline", &remapped)];
        let turn = |text: &str| json!({ "id": "T1", "kind": "turn", "minute": 0, "text": text, "numbers": extract_numbers(text) });
        let rust = turn(&rust_text);
        let f3 = |ts: &Value, rust: &Value, roots: &[(&str, &Value)], path: &str| {
            let values = DiffValues {
                expected: &ts["text"],
                actual: &rust["text"],
                actual_parent: Some(rust),
                cards: Some((ts, rust)),
                expected_roots: roots,
                actual_roots: roots,
            };
            find_expected_in(EXPECTED_DIFFS, path, 420, &values).map(|d| d.id)
        };
        let ts_text =
            "0:00-2:00 经济转折：持平 → 蓝方领先 1500（蓝方 +1500）｜期间：击杀 蓝方0:0红方";
        for path in [
            "timelineCards[0].text",
            "timelineCards[0].numbers[2]",
            "timelineCards[0].numbers.length",
        ] {
            assert_eq!(f3(&turn(ts_text), &rust, &roots, path), Some("P2-F3"));
            // TS 数值与 TS 口径对不上
            let off =
                "0:00-2:00 经济转折：持平 → 蓝方领先 1400（蓝方 +1400）｜期间：击杀 蓝方0:0红方";
            assert_eq!(f3(&turn(off), &rust, &roots, path), None);
            // 「期间」不同
            let during =
                "0:00-2:00 经济转折：持平 → 蓝方领先 1500（蓝方 +1500）｜期间：击杀 蓝方1:0红方";
            assert_eq!(f3(&turn(during), &rust, &roots, path), None);
            // 时间窗不同（名册外玩家改变了窗口选择）
            let window =
                "1:00-3:00 经济转折：持平 → 蓝方领先 1500（蓝方 +1500）｜期间：击杀 蓝方0:0红方";
            assert_eq!(f3(&turn(window), &rust, &roots, path), None);
            // 卡种不对
            let mut not_turn = turn(ts_text);
            not_turn["kind"] = Value::from("fight");
            assert_eq!(f3(&not_turn, &rust, &roots, path), None);
            // 缺上下文
            assert_eq!(f3(&turn(ts_text), &rust, &[], path), None);
        }
        // 帧里没有名册外玩家：两口径相同，TS 文本的偏移解释不了
        let mut plain = tl.clone();
        for f in &mut plain.frames {
            f.players.retain(|p| p.participant_id != 11);
        }
        let plain = serde_json::to_value(&plain).unwrap();
        let roots = [("snapshot", &snapshot), ("remappedTimeline", &plain)];
        assert_eq!(
            f3(&turn(ts_text), &rust, &roots, "timelineCards[0].text"),
            None
        );
    }

    #[test]
    fn should_detect_dropped_card() {
        let paths = mutated_paths(|e| {
            e["timelineCards"].as_array_mut().unwrap().pop();
        });
        assert_eq!(paths, vec!["timelineCards.length"]);
    }

    #[test]
    fn should_detect_reordered_cards() {
        let paths = mutated_paths(|e| {
            e["timelineCards"].as_array_mut().unwrap().swap(0, 1);
        });
        assert!(
            paths.contains(&"timelineCards[0].id".to_string()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"timelineCards[1].id".to_string()),
            "{paths:?}"
        );
        assert!(
            paths
                .iter()
                .all(|p| p.starts_with("timelineCards[0].") || p.starts_with("timelineCards[1].")),
            "{paths:?}"
        );
    }

    #[test]
    fn should_detect_card_number_and_minute_mutations() {
        let k = golden_a_cards()
            .iter()
            .position(|c| !c["numbers"].as_array().unwrap().is_empty())
            .expect("A 至少一张卡片带数字");
        let paths = mutated_paths(|e| {
            let n = &mut e["timelineCards"][k]["numbers"][0];
            *n = Value::from(n.as_f64().unwrap() + 1.0);
        });
        assert_eq!(paths, vec![format!("timelineCards[{k}].numbers[0]")]);
        let paths = mutated_paths(|e| {
            let m = &mut e["timelineCards"][0]["minute"];
            *m = Value::from(m.as_f64().unwrap() + 1e-6);
        });
        assert_eq!(paths, vec!["timelineCards[0].minute"]);
        // 容差内的浮点噪声不报
        let paths = mutated_paths(|e| {
            let m = &mut e["timelineCards"][0]["minute"];
            *m = Value::from(m.as_f64().unwrap() + 1e-12);
        });
        assert!(paths.is_empty(), "{paths:?}");
    }

    #[test]
    fn should_detect_team_context_mutations() {
        let paths = mutated_paths(|e| {
            let d = &mut e["teamContext"]["4"]["deathsAfterTeammatesDown"];
            *d = Value::from(d.as_i64().unwrap() + 1);
        });
        assert_eq!(paths, vec!["teamContext.4.deathsAfterTeammatesDown"]);
        let paths = mutated_paths(|e| {
            e["teamContext"]["4"]["laneGoldDiff14"] = Value::Null;
        });
        assert_eq!(paths, vec!["teamContext.4.laneGoldDiff14"]);
    }

    #[test]
    fn should_detect_card_selection_mutations() {
        let paths = mutated_paths(|e| {
            e["cardSelection"]["overview"].as_array_mut().unwrap().pop();
        });
        assert_eq!(paths, vec!["cardSelection.overview.length"]);
        let paths = mutated_paths(|e| {
            e["cardSelection"]["players"]["4"][0] = Value::from("X99");
        });
        assert_eq!(paths, vec!["cardSelection.players.4[0]"]);
    }

    #[test]
    fn should_detect_nulled_timeline_cards() {
        let paths = mutated_paths(|e| {
            e["timelineCards"] = Value::Null;
        });
        assert_eq!(paths, vec!["timelineCards"]);
    }

    /// v1 黄金（无 P2 段）只比 P1 两个根，结果与 P1 期间一致
    #[test]
    fn should_check_only_p1_sections_of_v1_golden() {
        let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        golden["version"] = Value::from(1);
        let expected = golden["expected"].as_object_mut().unwrap();
        for key in P2_KEYS {
            expected.remove(key);
        }
        let report = check_golden(&golden).unwrap();
        assert_eq!(report.timeline_cards, None);
        assert_eq!(report.unregistered().count(), 0);
        assert_eq!(report.diffs.len(), 16, "回归局 A 只有 P1-F3×16");
    }

    #[test]
    fn should_reject_v2_golden_missing_p2_section() {
        for key in P2_KEYS {
            let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
            golden["expected"].as_object_mut().unwrap().remove(key);
            let err = check_golden(&golden).unwrap_err();
            assert!(err.contains(key), "{err}");
        }
        let err = check_golden(&json!({ "version": 0, "kind": "lcu", "name": "x" })).unwrap_err();
        assert!(err.contains("版本"), "{err}");
    }

    #[test]
    fn should_compare_timeline_cards_in_every_committed_golden() {
        for text in [
            GOLDEN_A,
            GOLDEN_B,
            GOLDEN_A_Q400,
            GOLDEN_A_NAMES,
            GOLDEN_A_APP_NAMES,
            GOLDEN_A_REMAP_MISS,
        ] {
            let golden: Value = serde_json::from_str(text).unwrap();
            assert_eq!(golden["version"], Value::from(GOLDEN_VERSION));
            let report = check_golden(&golden).unwrap();
            let n = golden["expected"]["timelineCards"].as_array().map(Vec::len);
            assert!(n.unwrap_or(0) > 0, "{} 没有时间线卡片", report.name);
            assert_eq!(report.timeline_cards, n, "{}", report.name);
            // P1 差异只在 snapshot 段；卡片段只允许 P2 登记项（P2-Fn）放行的差异，队伍上下文与选卡一处都不许有
            let p2_registered = |d: &Diff| {
                d.path.starts_with("timelineCards")
                    && d.registered.is_some_and(|id| id.starts_with("P2-"))
            };
            let stray: Vec<&Diff> = report
                .diffs
                .iter()
                .filter(|d| !d.path.starts_with("snapshot.") && !p2_registered(d))
                .collect();
            assert!(
                stray.is_empty(),
                "{} 的 P2 段有差异：{stray:?}",
                report.name
            );
        }
    }

    /// v2 黄金 A 的 remap 失配变体里，TS 给失配玩家（pid 7）的全 0 视野卡
    fn remap_miss_vision_card() -> (Value, Value, Value) {
        let g: Value = serde_json::from_str(GOLDEN_A_REMAP_MISS).unwrap();
        let card = g["expected"]["timelineCards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["kind"] == "vision" && c["subjects"][0] == 7)
            .unwrap()
            .clone();
        (
            card,
            g["expected"]["snapshot"].clone(),
            g["expected"]["remappedTimeline"].clone(),
        )
    }

    /// P2-F1 谓词只认「名册内、帧里没出现的玩家的全 0 视野卡，且 Rust 侧无此卡」
    #[test]
    fn should_strip_only_all_zero_vision_card_of_unmapped_player() {
        let (card, snapshot, tl) = remap_miss_vision_card();
        let roots = [("snapshot", &snapshot), ("remappedTimeline", &tl)];
        let f1 = |card: &Value, actual: &Value| {
            p2_f1_vision_card_of_unmapped_player(&DiffValues {
                expected: card,
                actual,
                actual_parent: None,
                cards: None,
                expected_roots: &roots,
                actual_roots: &roots,
            })
        };
        assert!(f1(&card, &Value::Null));
        // Rust 侧不是缺卡
        assert!(!f1(&card, &card));
        // 文本里有一个非 0 计数（不是失配玩家的卡）
        let mut c = card.clone();
        c["text"] = Value::from(c["text"].as_str().unwrap().replacen("插眼0", "插眼1", 1));
        assert!(!f1(&c, &Value::Null));
        // 别的卡种
        let mut c = card.clone();
        c["kind"] = Value::from("lane");
        assert!(!f1(&c, &Value::Null));
        // 主体换成帧里有数据的玩家（同队 pid 6），文本照搬
        let mut c = card.clone();
        c["subjects"] = json!([6]);
        assert!(!f1(&c, &Value::Null));
        // 主体不在名册
        let mut c = card.clone();
        c["subjects"] = json!([11]);
        assert!(!f1(&c, &Value::Null));
        // 缺上下文时不放行
        assert!(!p2_f1_vision_card_of_unmapped_player(&DiffValues {
            expected: &card,
            actual: &Value::Null,
            actual_parent: None,
            cards: None,
            expected_roots: &[],
            actual_roots: &[],
        }));
        // 只有一侧认定失配也不放行：另一侧帧里有 pid 7、或缺这一侧的上下文
        let mut seen = tl.clone();
        let first = seen["frames"][0]["players"][0].clone();
        let mut p7 = first;
        p7["participantId"] = Value::from(7);
        seen["frames"][0]["players"]
            .as_array_mut()
            .unwrap()
            .push(p7);
        let with_pid7 = [("snapshot", &snapshot), ("remappedTimeline", &seen)];
        for (ts_roots, rust_roots) in [
            (&roots[..], &with_pid7[..]),
            (&with_pid7[..], &roots[..]),
            (&roots[..], &[][..]),
            (&[][..], &roots[..]),
        ] {
            assert!(!p2_f1_vision_card_of_unmapped_player(&DiffValues {
                expected: &card,
                actual: &Value::Null,
                actual_parent: None,
                cards: None,
                expected_roots: ts_roots,
                actual_roots: rust_roots,
            }));
        }
    }

    /// 要摘卡但 TS 视野卡 id 不是按序连续的 V1..Vn 时，比对直接报错，不猜编号
    #[test]
    fn should_fail_loudly_on_non_contiguous_vision_ids() {
        for (k, id) in [(9, "V99"), (1, "V3")] {
            let mut golden: Value = serde_json::from_str(GOLDEN_A_REMAP_MISS).unwrap();
            let card = golden["expected"]["timelineCards"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .filter(|c| c["kind"] == "vision")
                .nth(k)
                .unwrap();
            card["id"] = Value::from(id);
            let err = check_golden(&golden).unwrap_err();
            assert!(err.contains("V1..V10"), "{err}");
        }
    }

    /// TS 卡不满足 P2-F1 谓词时不摘：Rust 少的那张卡照常以登记表外的长度差暴露
    #[test]
    fn should_flag_vision_card_kept_for_unmapped_player() {
        let mut golden: Value = serde_json::from_str(GOLDEN_A_REMAP_MISS).unwrap();
        let cards = golden["expected"]["timelineCards"].as_array_mut().unwrap();
        let card = cards
            .iter_mut()
            .find(|c| c["kind"] == "vision" && c["subjects"][0] == 7)
            .unwrap();
        card["text"] = Value::from(card["text"].as_str().unwrap().replacen("插眼0", "插眼1", 1));
        let report = check_golden(&golden).unwrap();
        let paths: Vec<&str> = report.unregistered().map(|d| d.path.as_str()).collect();
        assert!(paths.contains(&"timelineCards.length"), "{paths:?}");
        assert!(report.diffs.iter().all(|d| d.registered != Some("P2-F1")));
    }

    /// 摘卡后剩余视野卡与选卡按 TS 编号规则重编号：V8→V7…，失配玩家的单人选卡里不再有其视野卡
    #[test]
    fn should_renumber_vision_cards_and_selection_after_strip() {
        let g: Value = serde_json::from_str(GOLDEN_A_REMAP_MISS).unwrap();
        let (snapshot, tl) = (
            &g["expected"]["snapshot"],
            &g["expected"]["remappedTimeline"],
        );
        let mut cards = g["expected"]["timelineCards"].clone();
        let mut selection = g["expected"]["cardSelection"].clone();
        let roots = [("snapshot", snapshot), ("remappedTimeline", tl)];
        let removed = strip_p2_f1_cards(&mut cards, &mut selection, &roots, &roots).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].expected["id"], "V7");
        let vision: Vec<(&str, i64)> = cards
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"] == "vision")
            .map(|c| {
                (
                    c["id"].as_str().unwrap(),
                    c["subjects"][0].as_i64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            vision,
            vec![
                ("V1", 1),
                ("V2", 2),
                ("V3", 3),
                ("V4", 4),
                ("V5", 5),
                ("V6", 6),
                ("V7", 8),
                ("V8", 9),
                ("V9", 10)
            ]
        );
        let ts_p7 = g["expected"]["cardSelection"]["players"]["7"]
            .as_array()
            .unwrap();
        let p7 = selection["players"]["7"].as_array().unwrap();
        assert_eq!(p7.len() + 1, ts_p7.len());
        assert!(!p7.contains(&Value::from("V7")));
        let ts_p8 = &g["expected"]["cardSelection"]["players"]["8"];
        assert!(ts_p8.as_array().unwrap().contains(&Value::from("V8")));
        assert!(selection["players"]["8"]
            .as_array()
            .unwrap()
            .contains(&Value::from("V7")));
    }

    /// 没有可摘的卡时原样不动
    #[test]
    fn should_leave_cards_untouched_without_unmapped_players() {
        let g: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let mut cards = g["expected"]["timelineCards"].clone();
        let mut selection = g["expected"]["cardSelection"].clone();
        let roots = [
            ("snapshot", &g["expected"]["snapshot"]),
            ("remappedTimeline", &g["expected"]["remappedTimeline"]),
        ];
        let removed = strip_p2_f1_cards(&mut cards, &mut selection, &roots, &roots).unwrap();
        assert!(removed.is_empty());
        assert_eq!(cards, g["expected"]["timelineCards"]);
        assert_eq!(selection, g["expected"]["cardSelection"]);
    }

    /// F1 垫片：TS 黄金的 400 局已有对线卡与视野卡（不带垫片时 TS 按大乱斗处理、没有这两类），且 Rust 逐张一致
    #[test]
    fn should_reach_lane_and_vision_cards_in_queue_400_via_f1_shim() {
        let golden: Value = serde_json::from_str(GOLDEN_A_Q400).unwrap();
        let kinds: BTreeSet<&str> = golden["expected"]["timelineCards"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["kind"].as_str())
            .collect();
        assert!(
            kinds.contains("lane") && kinds.contains("vision"),
            "{kinds:?}"
        );
        assert_eq!(
            golden["expected"]["snapshot"]["modeContext"]["hasLanes"],
            Value::Bool(false)
        );
        let report = check_golden(&golden).unwrap();
        assert_eq!(report.unregistered().count(), 0);
    }

    /// F4 垫片：缺名黄金的死亡卡里，名字已是 F4 规则的结果（与 Rust 快照名一致）
    #[test]
    fn should_carry_f4_names_into_death_cards() {
        for text in [GOLDEN_A_NAMES, GOLDEN_A_APP_NAMES] {
            let golden: Value = serde_json::from_str(text).unwrap();
            let deaths: Vec<(i64, &str)> = golden["expected"]["timelineCards"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["kind"] == "death")
                .map(|c| {
                    (
                        c["subjects"][0].as_i64().unwrap(),
                        c["text"].as_str().unwrap(),
                    )
                })
                .collect();
            for (pid, shown) in [(3, "(玩家3)"), (7, "(旧召唤师名)"), (8, "(未知玩家)")]
            {
                let mine: Vec<&str> = deaths
                    .iter()
                    .filter(|(p, _)| *p == pid)
                    .map(|(_, t)| *t)
                    .collect();
                assert!(
                    !mine.is_empty(),
                    "{} 里 pid {pid} 没有死亡卡",
                    golden["name"]
                );
                for t in mine {
                    assert!(
                        t.contains(shown) && !t.contains('#') && !t.contains("undefined"),
                        "{} pid {pid}: {t}",
                        golden["name"]
                    );
                }
            }
        }
    }

    fn assert_golden_clean(text: &str) {
        let golden: Value = serde_json::from_str(text).expect("黄金是合法 JSON");
        let report = check_golden(&golden).expect("黄金可比对");
        let bad: Vec<&Diff> = report.unregistered().collect();
        assert!(
            bad.is_empty(),
            "{} 有 {} 处登记表外差异，前 10 处：{:#?}",
            report.name,
            bad.len(),
            &bad[..bad.len().min(10)]
        );
    }

    /// 登记表外为 0，且登记内差异按编号计数恰好等于 `pinned`（防止登记项悄悄多放行或修复失效）
    fn assert_registered_exactly(text: &str, pinned: &[(&str, usize)]) {
        assert_golden_clean(text);
        let golden: Value = serde_json::from_str(text).unwrap();
        let report = check_golden(&golden).unwrap();
        let mut got: std::collections::BTreeMap<&str, usize> = Default::default();
        for d in report
            .diffs
            .iter()
            .chain(report.stages.iter().flat_map(|s| s.diffs.iter()))
        {
            *got.entry(d.registered.unwrap()).or_default() += 1;
        }
        let want: std::collections::BTreeMap<&str, usize> = pinned.iter().copied().collect();
        assert_eq!(got, want, "{} 的登记内差异与钉住的不符", report.name);
    }

    #[test]
    fn should_match_ts_golden_regression_a() {
        assert_registered_exactly(GOLDEN_A, &[("P1-F3", 16), ("P2-F2", 90), ("P3-L1", 4)]);
        assert_p3_l1_transitions(GOLDEN_A, &[("败 被连累→甩锅", 1), ("胜 尽力→正常", 3)]);
        assert_p2_f2_transitions(GOLDEN_A, &[("死亡卡 最近队友→最近存活队友", 46)]);
    }

    #[test]
    fn should_match_ts_golden_regression_b() {
        assert_registered_exactly(GOLDEN_B, &[("P1-F3", 16), ("P2-F2", 131), ("P3-L1", 4)]);
        assert_p2_f2_transitions(
            GOLDEN_B,
            &[
                ("死亡卡 最近队友→最近存活队友", 62),
                ("死亡卡 最近队友→存活队友：无", 4),
            ],
        );
        assert_p3_l1_transitions(
            GOLDEN_B,
            &[
                ("败 被连累→甩锅", 1),
                ("胜 尽力→正常", 1),
                ("败 正常→尽力", 2),
            ],
        );
    }

    /// 回归局 A 改 queueId=400 后由 TS 实生成的黄金：F1 全部生效
    #[test]
    fn should_match_ts_golden_regression_a_queue_400() {
        assert_registered_exactly(
            GOLDEN_A_Q400,
            &[("P1-F1", 32), ("P1-F3", 16), ("P2-F2", 90), ("P3-L1", 4)],
        );
        assert_p2_f2_transitions(GOLDEN_A_Q400, &[("死亡卡 最近队友→最近存活队友", 46)]);
        assert_p3_l1_transitions(GOLDEN_A_Q400, &[("败 被连累→甩锅", 1), ("胜 尽力→正常", 3)]);
    }

    /// 回归局 A 删掉三名玩家的部分名字字段后由 TS 实生成的黄金：F4 全部生效
    /// app 形状、空串名字：TS 拼出 "玩家3#"、"#"、"#0000"；app Stats 无视野字段，F3 不出现
    #[test]
    fn should_match_ts_golden_regression_a_app_blank_names() {
        assert_registered_exactly(
            GOLDEN_A_APP_NAMES,
            &[("P1-F4", 12), ("P2-F2", 90), ("P3-L1", 3)],
        );
        assert_p2_f2_transitions(GOLDEN_A_APP_NAMES, &[("死亡卡 最近队友→最近存活队友", 46)]);
        assert_p3_l1_transitions(
            GOLDEN_A_APP_NAMES,
            &[("败 被连累→甩锅", 1), ("胜 尽力→正常", 2)],
        );
    }

    #[test]
    fn should_match_ts_golden_regression_a_missing_names() {
        assert_registered_exactly(
            GOLDEN_A_NAMES,
            &[("P1-F3", 16), ("P1-F4", 12), ("P2-F2", 90), ("P3-L1", 4)],
        );
        assert_p2_f2_transitions(GOLDEN_A_NAMES, &[("死亡卡 最近队友→最近存活队友", 46)]);
        assert_p3_l1_transitions(
            GOLDEN_A_NAMES,
            &[("败 被连累→甩锅", 1), ("胜 尽力→正常", 3)],
        );
    }

    /// 回归局 A 的 remap 失配变体：TS 给失配玩家出的全 0 视野卡由 P2-F1 摘掉，其余卡逐张一致
    #[test]
    fn should_match_ts_golden_regression_a_remap_miss() {
        assert_registered_exactly(
            GOLDEN_A_REMAP_MISS,
            &[("P1-F3", 16), ("P2-F1", 1), ("P2-F2", 76), ("P3-L1", 3)],
        );
        // pid 7 的帧 remap 失配，少 10 张死亡卡（74 张），队友段改写也相应少
        assert_p2_f2_transitions(GOLDEN_A_REMAP_MISS, &[("死亡卡 最近队友→最近存活队友", 39)]);
        assert_p3_l1_transitions(
            GOLDEN_A_REMAP_MISS,
            &[("败 被连累→甩锅", 1), ("胜 尽力→正常", 2)],
        );
    }

    #[test]
    fn should_detect_injected_mutation() {
        let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let kda = golden["expected"]["snapshot"]["players"][0]["kda"]
            .as_f64()
            .unwrap();
        golden["expected"]["snapshot"]["players"][0]["kda"] = Value::from(kda + 0.01);
        golden["expected"]["snapshot"]["teams"][0]["result"] = Value::from("平局");
        let report = check_golden(&golden).unwrap();
        let paths: Vec<&str> = report.unregistered().map(|d| d.path.as_str()).collect();
        assert!(paths.contains(&"snapshot.players[0].kda"), "{paths:?}");
        assert!(paths.contains(&"snapshot.teams[0].result"), "{paths:?}");
    }

    #[test]
    fn should_reject_unknown_golden_version() {
        let err = check_golden(&json!({ "version": 99, "kind": "lcu", "name": "x" })).unwrap_err();
        assert!(err.contains("版本"), "{err}");
    }

    /// 每份入库黄金都比了评分（10 人），P3 三个根一处差异都没有，且都有阵亡归责可比
    #[test]
    fn should_compare_scores_in_every_committed_golden() {
        for text in [
            GOLDEN_A,
            GOLDEN_B,
            GOLDEN_A_Q400,
            GOLDEN_A_NAMES,
            GOLDEN_A_APP_NAMES,
            GOLDEN_A_REMAP_MISS,
            GOLDEN_A_SGP,
            GOLDEN_A_NOTL,
            GOLDEN_A_SGP_NOTL,
        ] {
            let golden: Value = serde_json::from_str(text).unwrap();
            assert_eq!(golden["version"], Value::from(GOLDEN_VERSION));
            let report = check_golden(&golden).unwrap();
            assert_eq!(report.scores, Some(10), "{}", report.name);
            let p3: Vec<&Diff> = report
                .diffs
                .iter()
                .filter(|d| P3_KEYS.iter().any(|k| d.path.starts_with(k)))
                .collect();
            assert!(p3.is_empty(), "{} 的 P3 段有差异：{p3:?}", report.name);
            if report.name.ends_with("-notl") {
                // 无时间线黄金：deaths / metrics 为 null，评分走 `|notl` 分支
                assert!(golden["expected"]["deaths"].is_null(), "{}", report.name);
                assert!(golden["expected"]["metrics"].is_null(), "{}", report.name);
            } else {
                assert!(
                    golden["expected"]["deaths"]
                        .as_array()
                        .is_some_and(|d| !d.is_empty()),
                    "{} 没有阵亡归责",
                    report.name
                );
            }
        }
    }

    #[test]
    fn should_detect_score_mutations() {
        let paths = mutated_paths(|e| {
            let t = &mut e["scores"][0]["total"];
            *t = Value::from(t.as_f64().unwrap() + 0.01);
        });
        assert_eq!(paths, vec!["scores[0].total"]);
        let paths = mutated_paths(|e| {
            e["scores"][3]["label"] = Value::from("不存在的标签");
        });
        assert_eq!(paths, vec!["scores[3].label"]);
        let paths = mutated_paths(|e| {
            e["scores"][2]["band"] = Value::from("P0~P10");
        });
        assert_eq!(paths, vec!["scores[2].band"]);
        // TS 省略的 contributions 键与 Rust 的 null 等价；删掉一个有值的键则必须报出
        let paths = mutated_paths(|e| {
            e["scores"][0]["contributions"]
                .as_object_mut()
                .unwrap()
                .remove("teamfight");
        });
        assert_eq!(paths, vec!["scores[0].contributions.teamfight"]);
        let paths = mutated_paths(|e| {
            e["scores"][1]["mitigation"]["reasons"]
                .as_array_mut()
                .unwrap()
                .push(Value::from("多出来的理由"));
        });
        assert_eq!(paths, vec!["scores[1].mitigation.reasons.length"]);
    }

    #[test]
    fn should_detect_death_and_metric_mutations() {
        let paths = mutated_paths(|e| {
            e["deaths"][0]["kind"] = Value::from("不存在的类型");
        });
        assert_eq!(paths, vec!["deaths[0].kind"]);
        let paths = mutated_paths(|e| {
            e["deaths"].as_array_mut().unwrap().pop();
        });
        assert_eq!(paths, vec!["deaths.length"]);
        let paths = mutated_paths(|e| {
            let g = &mut e["metrics"]["4"]["fightAbsenceRate"];
            *g = Value::from(g.as_f64().unwrap_or(0.0) + 0.5);
        });
        assert_eq!(paths, vec!["metrics.4.fightAbsenceRate"]);
        let paths = mutated_paths(|e| {
            e["scores"][0]["deaths"] = Value::Null;
        });
        assert_eq!(paths, vec!["scores[0].deaths"]);
    }

    /// v2 黄金（无 P3 段）只比 P1 / P2，结果与 P2 期间一致
    #[test]
    fn should_check_only_p1_p2_sections_of_v2_golden() {
        let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        golden["version"] = Value::from(2);
        for key in P3_KEYS {
            golden["expected"].as_object_mut().unwrap().remove(key);
        }
        let report = check_golden(&golden).unwrap();
        assert_eq!(report.scores, None);
        assert!(report.timeline_cards.is_some());
        assert_eq!(report.unregistered().count(), 0);
        assert_eq!(report.diffs.len(), 16, "回归局 A 只有 P1-F3×16");
    }

    #[test]
    fn should_reject_v3_golden_missing_p3_section() {
        for key in P3_KEYS {
            let mut golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
            golden["expected"].as_object_mut().unwrap().remove(key);
            let err = check_golden(&golden).unwrap_err();
            assert!(err.contains(key), "{err}");
        }
    }

    #[test]
    fn should_match_ts_golden_regression_a_sgp() {
        assert_registered_exactly(GOLDEN_A_SGP, &[("P3-L1", 4)]);
        // SGP 黄金没有卡片根，P2-F2 只改卡片：本阶段零差异
        assert_p2_f2_transitions(GOLDEN_A_SGP, &[]);
        assert_p3_l1_transitions(GOLDEN_A_SGP, &[("败 被连累→甩锅", 1), ("胜 尽力→正常", 3)]);
    }

    #[test]
    fn should_detect_sgp_score_mutation_and_reject_old_sgp_golden() {
        let mut golden: Value = serde_json::from_str(GOLDEN_A_SGP).unwrap();
        golden["expected"]["scores"][5]["label"] = Value::from("不存在的标签");
        let report = check_golden(&golden).unwrap();
        let paths: Vec<&str> = report.unregistered().map(|d| d.path.as_str()).collect();
        assert_eq!(paths, vec!["scores[5].label"]);
        golden["version"] = Value::from(2);
        let err = check_golden(&golden).unwrap_err();
        assert!(err.contains("sgp"), "{err}");
    }

    #[test]
    fn should_match_ts_golden_regression_a_notl() {
        assert_registered_exactly(GOLDEN_A_NOTL, &[("P1-F3", 16), ("P3-L1", 4)]);
        assert_p3_l1_transitions(
            GOLDEN_A_NOTL,
            &[
                ("败 被连累→甩锅", 1),
                ("胜 尽力→正常", 2),
                ("败 正常→尽力", 1),
            ],
        );
    }

    #[test]
    fn should_match_ts_golden_regression_a_sgp_notl() {
        assert_registered_exactly(GOLDEN_A_SGP_NOTL, &[("P3-L1", 4)]);
        assert_p3_l1_transitions(
            GOLDEN_A_SGP_NOTL,
            &[
                ("败 被连累→甩锅", 1),
                ("胜 尽力→正常", 2),
                ("败 正常→尽力", 1),
            ],
        );
    }

    /// 无时间线黄金确实走了无时间线分支：输入没有时间线，评分与有时间线的回归局 A 不同（阈值 `|notl`、罪行截断）
    #[test]
    fn should_score_notl_goldens_with_no_timeline_branch() {
        let tl: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let tl_sgp: Value = serde_json::from_str(GOLDEN_A_SGP).unwrap();
        for (text, base) in [(GOLDEN_A_NOTL, &tl), (GOLDEN_A_SGP_NOTL, &tl_sgp)] {
            let notl: Value = serde_json::from_str(text).unwrap();
            assert!(notl["input"]["slim"].is_null(), "{}", notl["name"]);
            let a = notl["expected"]["scores"].as_array().unwrap();
            let b = base["expected"]["scores"].as_array().unwrap();
            assert_eq!(a.len(), b.len());
            let changed = a
                .iter()
                .zip(b)
                .filter(|(x, y)| x["total"] != y["total"] || x["label"] != y["label"])
                .count();
            assert!(changed > 0, "{} 的评分与有时间线版完全相同", notl["name"]);
        }
    }

    /// 两条装配同源（回归局 A、分路相同）：阵亡归责只看时间线与名册分路，SGP 黄金与 LCU 黄金的 deaths 逐条一致
    #[test]
    fn should_attribute_same_deaths_on_lcu_and_sgp_paths_of_regression_a() {
        let lcu: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let sgp: Value = serde_json::from_str(GOLDEN_A_SGP).unwrap();
        assert_eq!(lcu["expected"]["deaths"], sgp["expected"]["deaths"]);
    }

    /// 全部入库黄金（LCU 与 SGP、有 / 无时间线）
    const ALL_GOLDENS: [&str; 9] = [
        GOLDEN_A,
        GOLDEN_B,
        GOLDEN_A_Q400,
        GOLDEN_A_NAMES,
        GOLDEN_A_APP_NAMES,
        GOLDEN_A_REMAP_MISS,
        GOLDEN_A_SGP,
        GOLDEN_A_NOTL,
        GOLDEN_A_SGP_NOTL,
    ];

    // ═════ 分阶段对拍 ═════
    #[test]
    fn should_normalize_stage_paths() {
        assert_eq!(stage_path("scores[3].label"), "scores[*].label");
        assert_eq!(
            stage_path("metrics.4.deathCostPerMin"),
            "metrics.{pid}.deathCostPerMin"
        );
        assert_eq!(
            stage_path("scores[1].deaths[0].kind"),
            "scores[*].deaths[*].kind"
        );
        assert_eq!(
            stage_path("timelineCards[12].numbers.length"),
            "timelineCards[*].numbers.length"
        );
    }

    #[test]
    fn should_keep_staged_fixes_complete_and_ordered() {
        let mut seen = BTreeSet::new();
        for (k, f) in STAGED_FIXES.iter().enumerate() {
            assert!(seen.insert(f.id), "{} 重复", f.id);
            assert!(
                EXPECTED_DIFFS.iter().all(|e| e.id != f.id),
                "{} 与 EXPECTED_DIFFS 重名",
                f.id
            );
            assert!(
                !f.paths.is_empty() && f.paths.iter().all(|p| !p.contains("**")),
                "{}",
                f.id
            );
            assert!(
                !f.ts.is_empty()
                    && !f.rust.is_empty()
                    && !f.reason.is_empty()
                    && !f.test.is_empty()
            );
            assert!(f.affects_score, "{} 影响分数 / 标签，须带标注复测", f.id);
            assert_ne!(
                fixes_through(k),
                fixes_through(k + 1),
                "第 {} 阶段没有打开新开关",
                k + 1
            );
        }
        assert_eq!(fixes_through(0), Fixes::NONE);
        assert_eq!(fixes_through(STAGED_FIXES.len()), Fixes::ALL);
    }

    /// 回归局 A 的 R₀ / R₁ 根（LCU 黄金）
    fn regression_a_roots(stage: usize) -> RustRoots {
        let golden: Value = serde_json::from_str(GOLDEN_A).unwrap();
        let (match_input, snap) = lcu_input_and_snapshot(&golden, "regression-a").unwrap();
        lcu_rust_roots(&match_input, &snap, 3, fixes_through(stage), "regression-a").unwrap()
    }

    /// 每份入库黄金（含 SGP 与无时间线变体）的 P3-L1 阶段：只有 `scores[*].label` 变化，且全部登记内。
    /// 总分与分项零差异：阶段里没有任何 `scores[*].label` 以外的路径，所以 `total` / `sub` / `contributions` 在 R₀→R_L1 间逐项相同
    #[test]
    fn should_attribute_label_changes_to_p3_l1_stage() {
        for text in ALL_GOLDENS {
            let golden: Value = serde_json::from_str(text).unwrap();
            let report = check_golden(&golden).unwrap();
            let stage = report
                .stages
                .iter()
                .find(|s| s.id == "P3-L1")
                .expect("有 P3-L1 阶段");
            for d in &stage.diffs {
                assert_eq!(
                    stage_path(&d.path),
                    "scores[*].label",
                    "{} {}",
                    report.name,
                    d.path
                );
                assert_eq!(d.registered, Some("P3-L1"), "{} {d:?}", report.name);
            }
            assert_eq!(
                stage.tags.values().sum::<usize>(),
                stage.diffs.len(),
                "{} 每处登记内差异都应有分类",
                report.name
            );
        }
    }

    /// 谓词的重算与 Rust 实际输出逐人一致；旧 / 新标签被篡改或转移不在清单里时不放行
    #[test]
    fn should_recompute_p3_l1_labels_and_reject_tampering() {
        let (r0, r1) = (regression_a_roots(0), regression_a_roots(1));
        let (before, after) = (r0.with_context(), r1.with_context());
        let scores = r1.scores.as_array().unwrap();
        for (i, s) in scores.iter().enumerate() {
            let pid = s["participantId"].as_i64().unwrap();
            let r = recompute_labels(&after, pid).expect("可重算");
            assert_eq!(r.new.as_str(), s["label"].as_str().unwrap(), "pid {pid}");
            assert_eq!(
                r.old.as_str(),
                r0.scores[i]["label"].as_str().unwrap(),
                "pid {pid}"
            );
            let path = format!("scores[{i}].label");
            let ok = |b: &str, a: &str| {
                p3_l1_new_label(&StageValues {
                    path: &path,
                    before: &Value::from(b),
                    after: &Value::from(a),
                    before_roots: &before,
                    after_roots: &after,
                })
            };
            let (old, new) = (r.old.as_str(), r.new.as_str());
            if old != new {
                assert!(ok(old, new), "pid {pid} {old}→{new} 应放行");
            }
            // 变异：任何不等于重算新 / 旧标签的值都不放行，哪怕转移本身在清单里
            for wrong in ALL_LABELS {
                if wrong != new {
                    assert!(!ok(old, wrong), "pid {pid} 新标签 {old}→{wrong} 不应放行");
                }
                if wrong != old {
                    assert!(!ok(wrong, new), "pid {pid} 旧标签 {wrong}→{new} 不应放行");
                }
            }
        }
    }

    /// 变异：整局经 `stage_report` 篡改单人的新 / 旧标签，篡改处必须落在登记表外
    #[test]
    fn should_not_absorb_wrong_p3_l1_labels_in_stage_report() {
        let (r0, r1) = (regression_a_roots(0), regression_a_roots(1));
        let n = r1.scores.as_array().unwrap().len();
        let unreg = |before: &RustRoots, after: &RustRoots| -> Vec<String> {
            stage_report(&STAGED_FIXES[0], 420, before, after)
                .diffs
                .iter()
                .filter(|d| d.registered.is_none())
                .map(|d| d.path.clone())
                .collect()
        };
        assert!(unreg(&r0, &r1).is_empty(), "未篡改时全部登记内");
        for i in 0..n {
            let (old, new) = (
                r0.scores[i]["label"].as_str().unwrap().to_string(),
                r1.scores[i]["label"].as_str().unwrap().to_string(),
            );
            for wrong in ALL_LABELS {
                if wrong != new && wrong != old {
                    let mut bad = r1.clone();
                    bad.scores[i]["label"] = Value::from(wrong);
                    assert_eq!(
                        unreg(&r0, &bad),
                        vec![
                            format!("scores[{i}].label"),
                            format!("scores[{i}].label<未按新规则重算>")
                        ],
                        "{i}: 新标签篡改为 {wrong}（{old}→{new}）"
                    );
                }
                if wrong != old && wrong != new {
                    let mut bad = r0.clone();
                    bad.scores[i]["label"] = Value::from(wrong);
                    assert_eq!(
                        unreg(&bad, &r1),
                        vec![format!("scores[{i}].label")],
                        "{i}: 旧标签篡改为 {wrong}（{old}→{new}）"
                    );
                }
            }
        }
    }

    const ALL_LABELS: [&str; 9] = [
        "Carry",
        "尽力",
        "犯罪",
        "被爆",
        "被连累",
        "缚地灵",
        "正常",
        "甩锅",
        "碾压",
    ];

    /// 规格「落地方式」逐条列出的转换才放行；败方缚地灵→尽力、犯罪→缚地灵、胜负错位一律不放行
    #[test]
    fn should_allow_only_listed_p3_l1_transitions() {
        let allowed = [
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
        for (old, new, win) in allowed {
            assert!(p3_l1_transition_allowed(old, new, win), "{old}→{new} {win}");
            assert!(
                !p3_l1_transition_allowed(old, new, !win) || (old, new) == ("被爆", "缚地灵"),
                "{old}→{new} 胜负错位不应放行"
            );
        }
        // 穷举：清单之外的每个 (旧, 新, 胜负) 都不放行
        for old in ALL_LABELS {
            for new in ALL_LABELS {
                for win in [false, true] {
                    assert_eq!(
                        p3_l1_transition_allowed(old, new, win),
                        allowed.contains(&(old, new, win)),
                        "{old}→{new} {win}"
                    );
                }
            }
        }
        // 用户 2026-11-29 明确排除或规则保证不出现的转换
        assert!(!p3_l1_transition_allowed("缚地灵", "尽力", false));
        assert!(!p3_l1_transition_allowed("犯罪", "缚地灵", false));
        assert!(!p3_l1_transition_allowed("犯罪", "尽力", false));
        assert!(!p3_l1_transition_allowed("被连累", "甩锅", true));
        assert!(!p3_l1_transition_allowed("Carry", "碾压", true));
        assert!(!p3_l1_transition_allowed("正常", "甩锅", false));
    }

    /// I1：该变没变的人也要被抓到——把一名 R_L1 里已改标签的人退回 R₀ 的旧标签（不产生任何差异），
    /// 逐人重算校验必须把他报成登记表外
    #[test]
    fn should_flag_player_whose_label_failed_to_change_in_stage() {
        let r0 = regression_a_roots(0);
        let r1 = regression_a_roots(1);
        let changed: Vec<usize> = (0..r1.scores.as_array().unwrap().len())
            .filter(|&i| r0.scores[i]["label"] != r1.scores[i]["label"])
            .collect();
        assert!(!changed.is_empty(), "回归局 A 应有改标签的人");
        for i in changed {
            let mut stale = r1.clone();
            stale.scores[i]["label"] = r0.scores[i]["label"].clone();
            let report = stage_report(&STAGED_FIXES[0], 420, &r0, &stale);
            assert!(
                report
                    .diffs
                    .iter()
                    .all(|d| d.registered.is_some() || d.path.contains("未按新规则重算")),
                "没有别的登记表外差异"
            );
            let bad: Vec<&str> = report
                .diffs
                .iter()
                .filter(|d| d.registered.is_none())
                .map(|d| d.path.as_str())
                .collect();
            assert_eq!(bad, vec![format!("scores[{i}].label<未按新规则重算>")]);
        }
    }

    /// 阶段里出现登记路径以外的变化（这里伪造一处总分变化）必须报为登记表外
    #[test]
    fn should_flag_stage_change_outside_registered_paths() {
        let r0 = regression_a_roots(0);
        let mut r1 = regression_a_roots(1);
        let t = r1.scores[0]["total"].as_f64().unwrap();
        r1.scores[0]["total"] = Value::from(t + 0.5);
        let report = stage_report(&STAGED_FIXES[0], 420, &r0, &r1);
        let stray: Vec<&str> = report
            .diffs
            .iter()
            .filter(|d| d.registered.is_none())
            .map(|d| d.path.as_str())
            .collect();
        // 总分被改后，该人按新分数重算的标签与 R_k 里的标签也对不上（逐人校验），同样登记表外
        assert_eq!(
            stray,
            vec!["scores[0].total", "scores[0].label<未按新规则重算>"]
        );
    }

    /// 入库黄金只覆盖 3 种转换；这里把一名非 Carry 的胜方改成「对线极高 + 14 分钟 +2000」，
    /// 经同一谓词核对「→碾压」：重算得碾压，清单内的旧标签放行，其他新标签不放行
    #[test]
    fn should_accept_dominant_only_when_recomputed_from_lane_and_gold_diff() {
        let mut r1 = regression_a_roots(1);
        let players = r1.scoring_inputs["players"].as_array().unwrap().clone();
        let i = players
            .iter()
            .enumerate()
            .position(|(i, p)| {
                p["win"] == true
                    && !p["timeline"].is_null()
                    && r1.scores[i]["label"] != "Carry"
                    && r1.scores[i]["label"] != "碾压"
            })
            .expect("回归局 A 有非 Carry 的胜方");
        r1.scoring_inputs["players"][i]["timeline"]["goldDiff14"] = Value::from(2000.0);
        r1.scores[i]["sub"]["lane"] = Value::from(100.0);
        let pid = r1.scores[i]["participantId"].as_i64().unwrap();
        let roots = r1.with_context();
        let r = recompute_labels(&roots, pid).unwrap();
        assert_eq!(r.new, VerdictLabel::Dominant);
        assert!(r.win);
        let path = format!("scores[{i}].label");
        let ok = |b: &str, a: &str| {
            p3_l1_new_label(&StageValues {
                path: &path,
                before: &Value::from(b),
                after: &Value::from(a),
                before_roots: &roots,
                after_roots: &roots,
            })
        };
        assert!(ok(r.old.as_str(), "碾压"), "{}→碾压 应放行", r.old.as_str());
        for wrong in ALL_LABELS {
            assert!(wrong == "碾压" || !ok(r.old.as_str(), wrong), "→{wrong}");
        }
        // 经济差不到 +1500 时重算不是碾压，同样的「→碾压」不再放行
        let mut low = r1.clone();
        low.scoring_inputs["players"][i]["timeline"]["goldDiff14"] = Value::from(1499.0);
        let roots = low.with_context();
        assert_ne!(
            recompute_labels(&roots, pid).unwrap().new,
            VerdictLabel::Dominant
        );
        assert!(!p3_l1_new_label(&StageValues {
            path: &path,
            before: &Value::from(r.old.as_str()),
            after: &Value::from("碾压"),
            before_roots: &roots,
            after_roots: &roots,
        }));
    }

    /// 钉住 P2-F2 阶段各分类的命中数（`死亡卡 …` 数 `.text`）；阶段差异只能在 `timelineCards` 下
    fn assert_p2_f2_transitions(text: &str, pinned: &[(&str, usize)]) {
        let golden: Value = serde_json::from_str(text).unwrap();
        let report = check_golden(&golden).unwrap();
        let stage = report.stages.iter().find(|s| s.id == "P2-F2").unwrap();
        let got: Vec<(&str, usize)> = stage.tags.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let mut want = pinned.to_vec();
        want.sort();
        assert_eq!(got, want, "{} 的 P2-F2 分类计数与钉住的不符", report.name);
        for d in &stage.diffs {
            assert!(
                d.path.starts_with("timelineCards["),
                "{} {}",
                report.name,
                d.path
            );
        }
    }

    /// 钉住 P3-L1 阶段各转换的命中人数（`<胜负> <旧>→<新>`）；总数等于该阶段的登记内差异数
    fn assert_p3_l1_transitions(text: &str, pinned: &[(&str, usize)]) {
        let golden: Value = serde_json::from_str(text).unwrap();
        let report = check_golden(&golden).unwrap();
        let stage = report.stages.iter().find(|s| s.id == "P3-L1").unwrap();
        let got: Vec<(&str, usize)> = stage.tags.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let mut want = pinned.to_vec();
        want.sort();
        assert_eq!(got, want, "{} 的 P3-L1 转换计数与钉住的不符", report.name);
    }

    // ═════ P2-F2 谓词 ═════
    fn death_card(text: &str) -> Value {
        json!({ "id": "D3", "kind": "death", "subjects": [3, 8], "minute": 20.0, "weight": 1.0,
                "text": text, "numbers": extract_numbers(text) })
    }

    const CARD_BEFORE: &str = "20:00 发条(玩家3) 死于中路｜击杀：妖姬｜伤害来源：无明细｜最近队友约 0 码｜之后 60 秒内己方丢失：无";

    #[test]
    fn should_accept_only_ally_segment_changes_in_death_cards() {
        let ok = |after: &str| p2_f2_death_card(&death_card(CARD_BEFORE), &death_card(after));
        assert!(ok(&CARD_BEFORE.replace(
            "最近队友约 0 码",
            "最近存活队友约 1000 码（1 名队友已先倒）"
        )));
        assert!(ok(
            &CARD_BEFORE.replace("最近队友约 0 码", "存活队友：无（4 名队友已先倒）")
        ));
        // 先倒人数为 0、距离变小、改到别的段、改两段：都不放行
        assert!(!ok(&CARD_BEFORE.replace(
            "最近队友约 0 码",
            "最近存活队友约 1000 码（0 名队友已先倒）"
        )));
        assert!(!p2_f2_death_card(
            &death_card(&CARD_BEFORE.replace("约 0 码", "约 900 码")),
            &death_card(
                &CARD_BEFORE.replace("最近队友约 0 码", "最近存活队友约 800 码（1 名队友已先倒）")
            )
        ));
        assert!(!ok(&CARD_BEFORE.replace("死于中路", "死于上路")));
        assert!(!ok(&CARD_BEFORE
            .replace(
                "最近队友约 0 码",
                "最近存活队友约 1000 码（1 名队友已先倒）"
            )
            .replace("无明细", "妖姬100%")));
        // 非死亡卡、数字与文本不符：不放行
        let mut lane = death_card(CARD_BEFORE);
        lane["kind"] = json!("lane");
        assert!(!p2_f2_death_card(&lane, &death_card(CARD_BEFORE)));
        let mut wrong =
            death_card(&CARD_BEFORE.replace("最近队友约 0 码", "存活队友：无（4 名队友已先倒）"));
        wrong["numbers"] = json!([]);
        assert!(!p2_f2_death_card(&death_card(CARD_BEFORE), &wrong));
    }

    /// P2-F2 只改卡片：R_L1 → R_F2 的阵亡 / 指标 / 评分 / 打分输入逐字节相同；在 R_F2 里篡改一处总分、一处阵亡类型，
    /// 都必须报成登记表外（路径在不在登记表里都不放行：谓词只认卡片路径）
    #[test]
    fn should_reject_score_and_death_changes_in_p2_f2_stage() {
        let (r1, r2) = (regression_a_roots(1), regression_a_roots(2));
        assert_eq!(r1.deaths, r2.deaths);
        assert_eq!(r1.metrics, r2.metrics);
        assert_eq!(r1.scores, r2.scores);
        assert_eq!(r1.scoring_inputs, r2.scoring_inputs);
        let mut tampered = r2.clone();
        let t = tampered.scores[0]["total"].as_f64().unwrap();
        tampered.scores[0]["total"] = Value::from(t + 0.5);
        let kind = tampered.deaths[0]["kind"].as_str().unwrap();
        let other = if kind == "isolated" {
            "collapse"
        } else {
            "isolated"
        };
        tampered.deaths[0]["kind"] = Value::from(other);
        let report = stage_report(&STAGED_FIXES[1], 420, &r1, &tampered);
        let stray: Vec<&str> = report
            .diffs
            .iter()
            .filter(|d| d.registered.is_none())
            .map(|d| d.path.as_str())
            .collect();
        assert!(stray.contains(&"scores[0].total"), "{stray:?}");
        assert!(stray.contains(&"deaths[0].kind"), "{stray:?}");
        assert!(report
            .diffs
            .iter()
            .filter(|d| d.registered.is_some())
            .all(|d| d.path.starts_with("timelineCards[")));
        // 谓词本身：非卡片路径一律不放行
        let roots = tampered.with_context();
        assert!(!p2_f2_dead_allies(&StageValues {
            path: "scores[0].total",
            before: &Value::from(t),
            after: &Value::from(t + 0.5),
            before_roots: &roots,
            after_roots: &roots,
        }));
    }

    /// 每份入库黄金的 P2-F2 阶段：差异全部登记内（计数在 should_match_ts_golden_* 里钉死）
    #[test]
    fn should_attribute_dead_ally_changes_to_p2_f2_stage() {
        for text in ALL_GOLDENS {
            let golden: Value = serde_json::from_str(text).unwrap();
            let report = check_golden(&golden).unwrap();
            let stage = report
                .stages
                .iter()
                .find(|s| s.id == "P2-F2")
                .expect("有 P2-F2 阶段");
            for d in &stage.diffs {
                assert_eq!(d.registered, Some("P2-F2"), "{} {d:?}", report.name);
            }
        }
    }

    /// 该变没变的死亡卡也要被抓到：把 R_F2 里改过队友段的卡退回 R_L1 的文本（前后阶段相同、不产生差异），
    /// 逐卡重算校验必须把它报成登记表外（只写队友段，不带卡片原文）
    #[test]
    fn should_flag_death_card_whose_ally_segment_failed_to_change() {
        let (r1, r2) = (regression_a_roots(1), regression_a_roots(2));
        let cards = r2.cards.as_array().unwrap();
        let changed: Vec<usize> = (0..cards.len())
            .filter(|&i| r1.cards[i]["text"] != r2.cards[i]["text"])
            .collect();
        assert!(!changed.is_empty(), "回归局 A 应有改了队友段的死亡卡");
        assert!(
            p2_f2_verify(&r2.with_context()).is_empty(),
            "Rust 本阶段的卡片逐张通过"
        );
        for i in changed {
            let mut stale = r2.clone();
            stale.cards[i] = r1.cards[i].clone();
            let report = stage_report(&STAGED_FIXES[1], 420, &r1, &stale);
            let bad: Vec<&Diff> = report
                .diffs
                .iter()
                .filter(|d| d.registered.is_none())
                .collect();
            assert_eq!(bad.len(), 1, "{bad:?}");
            assert_eq!(
                bad[0].path,
                format!("timelineCards[{i}].allySegment<未按 P2-F2 重算>")
            );
            assert!(bad[0].actual.as_str().unwrap().starts_with("最近队友约 "));
        }
    }

    /// 修复累加：P2-F2 阶段仍跑 P3-L1 的逐人标签校验（把一人的标签改成别的、按 R_F2 分数重算对不上即登记表外）
    #[test]
    fn should_run_earlier_stage_verifies_in_later_stages() {
        let (r1, mut r2) = (regression_a_roots(1), regression_a_roots(2));
        let label = r2.scores[0]["label"].as_str().unwrap().to_string();
        let other = ALL_LABELS.iter().find(|l| **l != label).unwrap();
        r2.scores[0]["label"] = Value::from(*other);
        let report = stage_report(&STAGED_FIXES[1], 420, &r1, &r2);
        assert!(
            report
                .diffs
                .iter()
                .any(|d| d.registered.is_none() && d.path == "scores[0].label<未按新规则重算>"),
            "{:?}",
            report.diffs
        );
    }

    /// 黄金是 TS 用 R₀ 入库数据算的：对拍钉住那份数据，入库基准换到 R₁ 后黄金仍成立
    #[test]
    fn should_pin_parity_scoring_data_to_r0_build() {
        assert_eq!(
            PARITY_SCORING_DATA.baseline.meta["builtAt"],
            "2026-11-28T07:31:00.485Z"
        );
        assert_eq!(
            PARITY_SCORING_DATA.thresholds.meta["builtAt"],
            "2026-11-28T07:31:00.485Z"
        );
    }
}
