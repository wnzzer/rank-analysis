//! 106 条线上玩家标注的队内一致率评测（P3；对拍 / 复测专用，子项目 3 再决定是否并入 Rust 管线）。
//!
//! 口径同 `scratchpad/ablation/zzAblation2.eval.ts` 的「现行」行：只取 420 / 440（队列集合取自 zzAblation2；zzAblation 的分路集合不同，故其数字不可直接对照）。
//! 「最关键」（key_pick）在本队没有队友总分严格更高记命中，「最犯罪」（blame_pick）在本队没有队友严格更低记命中；一致率 = 两类命中之和 / 两类样本之和。
//! 被跳过的局按 queueId 计数输出。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example label_agreement -- <ablation 目录> [--mode sgp-inputs|app] [--fixes none|l1|f2|all] [--scoring-data <目录>] [--expect <agree-ts.json>] [--out <结果.json>] [--baseline <之前的 --out.json>]
//!
//! - `sgp-inputs`（默认）：打分输入走 `scoring_inputs_from_summary`（TS `toScoringInputs` 的镜像），与 TS 评测同口径
//! - `app`：走 `from_sgp` + `analyze`（Rust 生产装配：分路解析、地图取 SUMMARY），只作对照
//! - `--fixes`：修复开关，`none`（= TS 纯行为）、`all`（默认，生产）或逗号分隔的编号（`l1` / `p3-l1`、`f2` / `p2-f2`）；未知编号退出码 2
//! - `--expect`：与 TS 导出逐局逐人比总分（|差| ≤ 1e-9，NaN/null 仅在两侧都是 NaN 时算一致）、标签与命中标记
//! - `--baseline`：读之前的 `--out` 文件前后对比，合计命中数下降或局 / 标注集合不同则退出码 1；基线与本次的 mode 不同、或 `fixes` 相同 / 缺失也退出码 1（防自比自过）。修复前后一律用 `--baseline`：先 `--fixes none --out before.json`，再 `--fixes l1 --baseline before.json`（P2-F2：先 `--fixes l1 --out`，再 `--fixes all --baseline`）
//! - `--scoring-data`：用该目录的 `baseline.json` + `thresholds.json` 打分（默认编译进来的入库数据）；数据身份（两份 `meta.builtAt`）写进 `--out` 的 `scoringData`。
//!   `--baseline` 对比时：数据相同则 fixes 必须不同（原规则）；数据不同则 fixes 必须相同（换基准复测，一次只变一个因素）；基线没记 `scoringData`（旧版 `--out`）直接拒绝，请重新生成
//! - `--out`：写出逐局命中与总分（含 `mode` 与 `fixes`），供修复前后对比；所有检查通过后才写，失败的跑不留文件
//!
//! ⚠️ 标注与对局数据含个人信息，目录与输出都只能在仓库外。
//!
//! 退出码：0 通过；1 读取 / 解析失败或与 `--expect` 不一致；2 用法错误

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use rank_analysis_lib::lcu::api::timeline::{slim_from_raw, RawDetailsJson};
use rank_analysis_lib::match_analysis::input::{from_sgp, NameTable, SgpSummary};
use rank_analysis_lib::match_analysis::scoring::baseline::{ScoringData, DEFAULT_SCORING_DATA};
use rank_analysis_lib::match_analysis::scoring::score::{
    score_players_with, scoring_inputs_from_summary, ScoringContext,
};
use rank_analysis_lib::match_analysis::{analyze_for_comparison, LabelMode};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fixes {
    p3_l1: bool,
    p2_f2: bool,
}
impl Fixes {
    const ALL: Self = Self {
        p3_l1: true,
        p2_f2: true,
    };
    const NONE: Self = Self {
        p3_l1: false,
        p2_f2: false,
    };
    fn labels(self) -> LabelMode {
        if self.p3_l1 {
            LabelMode::Current
        } else {
            LabelMode::Legacy
        }
    }
}
use serde::Deserialize;
use serde_json::{json, Value};

/// 标注里被选中的玩家（`slot` 即 participantId）
#[derive(Deserialize, Debug, Clone)]
struct Pick {
    slot: i64,
    #[serde(rename = "teamId")]
    team_id: i64,
}

/// `labels.json` 的一条（只声明用到的字段）
#[derive(Deserialize, Debug, Clone)]
struct Label {
    game_id: i64,
    platform: String,
    key_pick: Option<Pick>,
    blame_pick: Option<Pick>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    SgpInputs,
    App,
}

/// 一名玩家的评测结果：participantId、队伍、总分、标签
#[derive(Debug, Clone, PartialEq)]
struct Row {
    participant_id: i64,
    team_id: i64,
    total: f64,
    label: String,
}

/// 一局的评测结果
#[derive(Debug, Clone, PartialEq)]
struct GameResult {
    id: String,
    key: Option<bool>,
    blame: Option<bool>,
    rows: Vec<Row>,
}

fn read_gz_json(path: &Path) -> Result<Value, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = String::new();
    GzDecoder::new(file)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// 去掉对象与其 `participants[*]` 里值为 null 的键：TS 用 `??` 读字段，显式 null 与缺失同义；
/// Rust 非 `Option` 字段遇 null 会整行拒收（规格「SGP 宽容度」待办），去掉后走 `#[serde(default)]`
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

/// 队内名次（TS `teamRank`）：1 + 同队里总分严格更高（`low` 时严格更低）的人数；被选者无分数时按 NaN 比较（恒为第 1，同 TS）
fn team_rank(rows: &[Row], pick: &Pick, low: bool) -> usize {
    let v = rows
        .iter()
        .find(|r| r.participant_id == pick.slot)
        .map_or(f64::NAN, |r| r.total);
    1 + rows
        .iter()
        .filter(|r| r.team_id == pick.team_id && if low { r.total < v } else { r.total > v })
        .count()
}

/// 评一局；非 420 / 440 返回 `Ok(Err(queueId))`
fn evaluate(
    dir: &Path,
    label: &Label,
    mode: Mode,
    fixes: Fixes,
    data: &ScoringData,
) -> Result<Result<GameResult, i64>, String> {
    let id = format!("{}_{}", label.platform, label.game_id);
    let games = dir.join("games");
    let mut summary_raw = read_gz_json(&games.join(format!("{id}.SUMMARY.json.gz")))?;
    let mut summary_json = summary_raw["json"].take();
    strip_nulls(&mut summary_json);
    let summary: SgpSummary =
        serde_json::from_value(summary_json).map_err(|e| format!("{id} SUMMARY: {e}"))?;
    if ![420, 440].contains(&summary.queue_id) {
        return Ok(Err(summary.queue_id));
    }
    let mut details_raw = read_gz_json(&games.join(format!("{id}.DETAILS.json.gz")))?;
    let details: RawDetailsJson = serde_json::from_value(details_raw["json"].take())
        .map_err(|e| format!("{id} DETAILS: {e}"))?;
    let slim = slim_from_raw(details, &HashMap::new());
    let rows: Vec<Row> = match mode {
        Mode::SgpInputs => {
            let s = scoring_inputs_from_summary(&summary, Some(&slim));
            let ctx = ScoringContext {
                queue_id: summary.queue_id,
                has_lanes: true,
            };
            let scores = score_players_with(&s.inputs, ctx, data, fixes.labels());
            s.inputs
                .iter()
                .zip(&scores)
                .map(|(p, sc)| Row {
                    participant_id: p.participant_id,
                    team_id: p.team_id,
                    total: sc.total,
                    label: sc.label.as_str().to_string(),
                })
                .collect()
        }
        Mode::App => {
            let a = analyze_for_comparison(
                &from_sgp(&summary, Some(&slim), &NameTable::default()),
                fixes.labels(),
                data,
            );
            a.snapshot
                .players
                .iter()
                .zip(&a.scores)
                .map(|(p, sc)| Row {
                    participant_id: p.participant_id,
                    team_id: p.team_id,
                    total: sc.total,
                    label: sc.label.as_str().to_string(),
                })
                .collect()
        }
    };
    let key = label
        .key_pick
        .as_ref()
        .map(|p| team_rank(&rows, p, false) == 1);
    let blame = label
        .blame_pick
        .as_ref()
        .map(|p| team_rank(&rows, p, true) == 1);
    Ok(Ok(GameResult {
        id,
        key,
        blame,
        rows,
    }))
}

/// 千分比（四舍五入）写成 `51.1%`
fn pct(hit: usize, n: usize) -> String {
    if n == 0 {
        return "—".to_string();
    }
    let permille = (hit * 1000 + n / 2) / n;
    format!("{}.{}%", permille / 10, permille % 10)
}

/// 总分是否一致：任一侧 NaN（TS 导出的 `null` 视同 NaN）仅当两侧都是 NaN 才算一致，否则按 1e-9 容差
fn totals_match(ts: Option<f64>, rust: f64) -> bool {
    let ts = ts.unwrap_or(f64::NAN);
    if ts.is_nan() || rust.is_nan() {
        return ts.is_nan() && rust.is_nan();
    }
    (ts - rust).abs() <= 1e-9
}

/// 与 TS 导出逐局逐人比；返回不一致描述（为空即一致）
fn compare_with_ts(results: &[GameResult], ts: &Value) -> Vec<String> {
    let mut bad = Vec::new();
    let empty = Vec::new();
    let ts_games = ts["games"].as_array().unwrap_or(&empty);
    if ts_games.len() != results.len() {
        bad.push(format!(
            "局数：TS {} / Rust {}",
            ts_games.len(),
            results.len()
        ));
        return bad;
    }
    for (g, t) in results.iter().zip(ts_games) {
        if t["id"] != g.id.as_str() {
            bad.push(format!("局序不同：TS {} / Rust {}", t["id"], g.id));
            continue;
        }
        if t["key"].as_bool() != g.key || t["blame"].as_bool() != g.blame {
            bad.push(format!(
                "{} 命中：TS key={} blame={} / Rust key={:?} blame={:?}",
                g.id, t["key"], t["blame"], g.key, g.blame
            ));
        }
        let rows = t["totals"].as_array().unwrap_or(&empty);
        if rows.len() != g.rows.len() {
            bad.push(format!(
                "{} 人数：TS {} / Rust {}",
                g.id,
                rows.len(),
                g.rows.len()
            ));
            continue;
        }
        for (r, tr) in g.rows.iter().zip(rows) {
            if tr["participantId"].as_i64() != Some(r.participant_id)
                || !totals_match(tr["total"].as_f64(), r.total)
            {
                bad.push(format!(
                    "{} pid {}：TS 总分 {} / Rust {}",
                    g.id, r.participant_id, tr["total"], r.total
                ));
            }
            if tr["label"].as_str() != Some(r.label.as_str()) {
                bad.push(format!(
                    "{} pid {}：TS 标签 {} / Rust {}",
                    g.id, r.participant_id, tr["label"], r.label
                ));
            }
        }
    }
    bad
}

/// 一局两类标注的命中标记（`None` 表示该局没有这类标注）
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hits {
    id: String,
    key: Option<bool>,
    blame: Option<bool>,
}

/// 命中数 / 样本数
fn tally(hits: &[Hits]) -> ((usize, usize), (usize, usize)) {
    let t = |f: fn(&Hits) -> Option<bool>| {
        let v: Vec<bool> = hits.iter().filter_map(f).collect();
        (v.iter().filter(|h| **h).count(), v.len())
    };
    (t(|h| h.key), t(|h| h.blame))
}

/// `--baseline` 的对比结果
#[derive(Debug, Default)]
struct BaselineReport {
    /// 逐条改变（局 id + 类别 + 旧→新），不含任何个人信息
    changes: Vec<String>,
    /// 局集合 / 标注集合不一致的描述；非空即失败
    structural: Vec<String>,
    /// 合计命中数是否下降
    dropped: bool,
}

impl BaselineReport {
    fn failed(&self) -> bool {
        self.dropped || !self.structural.is_empty()
    }
}

/// 前后对比：局集合与标注集合必须相同，合计命中数不得下降
fn baseline_compare(prev: &[Hits], cur: &[Hits]) -> BaselineReport {
    let mut rep = BaselineReport::default();
    let ids = |v: &[Hits]| v.iter().map(|h| h.id.clone()).collect::<Vec<_>>();
    if ids(prev) != ids(cur) {
        rep.structural.push(format!(
            "局集合不同：之前 {} 局 / 现在 {} 局",
            prev.len(),
            cur.len()
        ));
        return rep;
    }
    for (p, c) in prev.iter().zip(cur) {
        for (kind, a, b) in [("key", p.key, c.key), ("blame", p.blame, c.blame)] {
            if a.is_some() != b.is_some() {
                rep.structural
                    .push(format!("{} {kind}：标注有无不同 {a:?} → {b:?}", p.id));
            } else if a != b {
                rep.changes.push(format!(
                    "{} {kind}：{} → {}",
                    p.id,
                    if a == Some(true) { "命中" } else { "未中" },
                    if b == Some(true) { "命中" } else { "未中" }
                ));
            }
        }
    }
    let ((pk, _), (pb, _)) = tally(prev);
    let ((ck, _), (cb, _)) = tally(cur);
    rep.dropped = ck + cb < pk + pb;
    rep
}

/// 从 `--out` 写出的 JSON 里读回逐局命中
fn hits_from_json(v: &Value) -> Result<Vec<Hits>, String> {
    v["games"]
        .as_array()
        .ok_or("缺少 games 数组")?
        .iter()
        .map(|g| {
            Ok(Hits {
                id: g["id"].as_str().ok_or("缺少 id")?.to_string(),
                key: g["key"].as_bool(),
                blame: g["blame"].as_bool(),
            })
        })
        .collect()
}

/// mode 的名字（与 `--out` 里的 `mode` 字段一致）
fn mode_name(mode: Mode) -> &'static str {
    if mode == Mode::App {
        "app"
    } else {
        "sgp-inputs"
    }
}

/// `none` / `all` / 逗号分隔的修复编号（`l1` / `p3-l1`、`f2` / `p2-f2`）→ 开关；未知编号为 `None`。
/// `none` / `all` 只能单独出现
fn parse_fixes(s: &str) -> Option<Fixes> {
    match s {
        "none" => return Some(Fixes::NONE),
        "all" => return Some(Fixes::ALL),
        _ => {}
    }
    let mut f = Fixes::NONE;
    for id in s.split(',') {
        match id.trim() {
            "l1" | "p3-l1" => f.p3_l1 = true,
            "f2" | "p2-f2" => f.p2_f2 = true,
            _ => return None,
        }
    }
    Some(f)
}

/// 本次实际使用的开关：默认 `Fixes::ALL`（生产）；`--expect` 是 TS 对拍模式，只能用 `none`——
/// 未给 `--fixes` 时取 `none`，显式给了非 `none` 的值则报错（退出码 2），免得拿修复后的标签去和 TS 比
fn resolve_fixes(expect: bool, fixes: Option<Fixes>) -> Result<Fixes, String> {
    match (expect, fixes) {
        (false, f) => Ok(f.unwrap_or(Fixes::ALL)),
        (true, None) => Ok(Fixes::NONE),
        (true, Some(f)) if f == Fixes::NONE => Ok(f),
        (true, Some(f)) => Err(format!(
            "--expect 是 TS 对拍模式，只能搭配 --fixes none（或不给 --fixes）；收到 --fixes {}",
            fixes_name(f)
        )),
    }
}

/// 开关的稳定名字（写进 `--out` 的 `fixes`，供 `--baseline` 判断两次开关是否相同）：打开的编号用逗号连接，全关为 `none`
fn fixes_name(f: Fixes) -> String {
    let mut ids = Vec::new();
    if f.p3_l1 {
        ids.push("p3-l1");
    }
    if f.p2_f2 {
        ids.push("p2-f2");
    }
    if ids.is_empty() {
        "none".to_string()
    } else {
        ids.join(",")
    }
}

/// 空跑检查：评了 0 局或 0 条标注时返回错误描述（任何 mode 都适用，避免 0/0 空过）
fn empty_run_error(games: usize, picks: usize) -> Option<String> {
    (games == 0 || picks == 0).then(|| format!("空跑：评了 {games} 局 / {picks} 条标注，拒绝通过"))
}

/// `--baseline` 的前置检查：基线不得为空，其 mode 必须与本次一致，其 `fixes` 必须与本次不同（相同即自比自，缺失则无从确认）
fn baseline_precheck(
    prev: &[Hits],
    prev_mode: Option<&str>,
    prev_fixes: Option<&str>,
    cur_mode: &str,
    cur_fixes: &str,
) -> Option<String> {
    if prev.is_empty() {
        return Some("基线没有任何局，拒绝通过".to_string());
    }
    if prev_mode != Some(cur_mode) {
        return Some(format!(
            "mode 不一致：基线 {} / 本次 {cur_mode}",
            prev_mode.unwrap_or("缺失")
        ));
    }
    match prev_fixes {
        None => {
            return Some(
                "基线没有 fixes 字段，无法确认不是自己比自己；请用 --fixes 重新生成基线"
                    .to_string(),
            )
        }
        // 按解析后的开关比较（而非字符串），手改顺序 / 别名（`p2-f2,p3-l1`、`all`）也拦得住自比自
        Some(f) => match parse_fixes(f) {
            None => return Some(format!("基线的 fixes 值无法识别（{f}）")),
            Some(pf) if Some(pf.labels()) == parse_fixes(cur_fixes).map(Fixes::labels) => {
                return Some(format!(
                    "基线与本次的 fixes 相同（{f}），这是自比自，拒绝通过"
                ))
            }
            Some(_) => {}
        },
    }
    None
}

/// 打分数据的身份：两份 JSON 的 `meta.builtAt`（同一次构建才相同；路径写法不同不会被当成不同数据）
fn data_id(d: &ScoringData) -> Result<String, String> {
    let at = |name: &str, v: &Value| {
        v["builtAt"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("{name} 缺 meta.builtAt，无法识别打分数据身份"))
    };
    Ok(format!(
        "{}|{}",
        at("baseline.json", &d.baseline.meta)?,
        at("thresholds.json", &d.thresholds.meta)?
    ))
}

/// 带打分数据身份的前置检查：基线没记 `scoringData` 一律拒绝（旧文件可能数据与 fixes 同时变过，无从确认）；数据相同 → 原规则 [`baseline_precheck`]；
/// 数据不同 → 基线须非空、mode 相同、fixes 可识别且与本次相同（换基准复测一次只变一个因素）
#[allow(clippy::too_many_arguments)]
fn baseline_precheck_with_data(
    prev: &[Hits],
    prev_mode: Option<&str>,
    prev_fixes: Option<&str>,
    prev_data: Option<&str>,
    cur_mode: &str,
    cur_fixes: &str,
    cur_data: &str,
) -> Option<String> {
    let Some(prev_data) = prev_data else {
        return Some("基线缺 scoringData，请用当前版本重新生成".to_string());
    };
    if prev_data == cur_data {
        return baseline_precheck(prev, prev_mode, prev_fixes, cur_mode, cur_fixes);
    }
    if prev.is_empty() {
        return Some("基线没有任何局，拒绝通过".to_string());
    }
    if prev_mode != Some(cur_mode) {
        return Some(format!(
            "mode 不一致：基线 {} / 本次 {cur_mode}",
            prev_mode.unwrap_or("缺失")
        ));
    }
    match prev_fixes.map(|f| (f, parse_fixes(f))) {
        None => {
            Some("基线没有 fixes 字段，无法确认只换了基准；请用 --fixes 重新生成基线".to_string())
        }
        Some((f, None)) => Some(format!("基线的 fixes 值无法识别（{f}）")),
        Some((f, Some(pf))) if Some(pf.labels()) != parse_fixes(cur_fixes).map(Fixes::labels) => {
            Some(format!(
            "换基准复测要求 fixes 相同：基线 {f} / 本次 {cur_fixes}（不能同时换基准与修复开关）"
        ))
        }
        Some(_) => None,
    }
}

/// 命令行参数
#[derive(Debug, Default, PartialEq)]
struct Args {
    dir: Option<PathBuf>,
    mode: Option<Mode>,
    fixes: Option<Fixes>,
    expect: Option<PathBuf>,
    out: Option<PathBuf>,
    baseline: Option<PathBuf>,
    scoring_data: Option<PathBuf>,
}

/// 解析参数；带值的开关缺值、未知形态、重复位置参数都返回 `Err`
fn parse_args(args: Vec<String>) -> Result<Args, ()> {
    let mut r = Args::default();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--mode" => {
                r.mode = Some(match it.next().as_deref() {
                    Some("sgp-inputs") => Mode::SgpInputs,
                    Some("app") => Mode::App,
                    _ => return Err(()),
                })
            }
            "--fixes" => r.fixes = Some(it.next().as_deref().and_then(parse_fixes).ok_or(())?),
            "--expect" => r.expect = Some(PathBuf::from(it.next().ok_or(())?)),
            "--out" => r.out = Some(PathBuf::from(it.next().ok_or(())?)),
            "--baseline" => r.baseline = Some(PathBuf::from(it.next().ok_or(())?)),
            "--scoring-data" => r.scoring_data = Some(PathBuf::from(it.next().ok_or(())?)),
            s if s.starts_with("--") => return Err(()),
            _ if r.dir.is_none() => r.dir = Some(PathBuf::from(a)),
            _ => return Err(()),
        }
    }
    Ok(r)
}

fn usage() -> i32 {
    eprintln!("用法：label_agreement <ablation 目录> [--mode sgp-inputs|app] [--fixes none|l1|f2|all] [--scoring-data <目录>] [--expect <agree-ts.json>] [--out <结果.json>] [--baseline <之前的 --out.json>]");
    2
}

fn main() {
    std::process::exit(run(std::env::args().skip(1).collect()));
}

/// `--out` 文件内容：逐局命中与总分
fn out_body(
    results: &[GameResult],
    mode: Mode,
    fixes: Fixes,
    data: &str,
    (key_hit, key_n): (usize, usize),
    (blame_hit, blame_n): (usize, usize),
    skipped_by_queue: &std::collections::BTreeMap<i64, usize>,
) -> Value {
    let games: Vec<Value> = results
        .iter()
        .map(|g| {
            json!({
                "id": g.id,
                "key": g.key,
                "blame": g.blame,
                "totals": g.rows.iter().map(|r| json!({
                    "participantId": r.participant_id, "total": r.total, "label": r.label
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "mode": mode_name(mode),
        "fixes": fixes_name(fixes),
        "scoringData": data,
        "keyHit": key_hit, "keyN": key_n, "blameHit": blame_hit, "blameN": blame_n,
        "skippedQueue": skipped_by_queue.values().sum::<usize>(), "skippedByQueue": skipped_by_queue, "games": games,
    })
}

fn run(args: Vec<String>) -> i32 {
    let Ok(parsed) = parse_args(args) else {
        return usage();
    };
    let mode = parsed.mode.unwrap_or(Mode::SgpInputs);
    let fixes = match resolve_fixes(parsed.expect.is_some(), parsed.fixes) {
        Ok(f) => f,
        Err(msg) => {
            eprintln!("{msg}");
            return 2;
        }
    };
    let (expect, out, baseline) = (parsed.expect, parsed.out, parsed.baseline);
    let Some(dir) = parsed.dir else {
        return usage();
    };
    let owned_data;
    let data: &ScoringData = match &parsed.scoring_data {
        Some(d) => {
            owned_data = match ScoringData::from_dir(d) {
                Ok(x) => x,
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            };
            &owned_data
        }
        None => &DEFAULT_SCORING_DATA,
    };
    let cur_data = match data_id(data) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let labels: Vec<Label> = match std::fs::read_to_string(dir.join("labels.json"))
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(l) => l,
        Err(e) => {
            eprintln!("读 labels.json 失败: {e}");
            return 1;
        }
    };

    let (mut results, mut errors) = (Vec::new(), 0usize);
    let mut skipped_by_queue: std::collections::BTreeMap<i64, usize> = Default::default();
    for label in &labels {
        match evaluate(&dir, label, mode, fixes, data) {
            Ok(Ok(r)) => results.push(r),
            Ok(Err(q)) => *skipped_by_queue.entry(q).or_default() += 1,
            Err(e) => {
                errors += 1;
                eprintln!("[错误] {e}");
            }
        }
    }
    let count = |f: fn(&GameResult) -> Option<bool>| -> (usize, usize) {
        let vals: Vec<bool> = results.iter().filter_map(f).collect();
        (vals.iter().filter(|h| **h).count(), vals.len())
    };
    let skipped: usize = skipped_by_queue.values().sum();
    let (key_hit, key_n) = count(|g| g.key);
    let (blame_hit, blame_n) = count(|g| g.blame);
    let (hit, n) = (key_hit + blame_hit, key_n + blame_n);
    println!(
        "[{} fixes={} data={}] 关键 {key_hit}/{key_n}（{}）  犯罪 {blame_hit}/{blame_n}（{}）  合计 {hit}/{n} = {}  跳过非 420/440 {skipped}（按 queueId {skipped_by_queue:?}）  失败 {errors}",
        mode_name(mode),
        fixes_name(fixes),
        cur_data,
        pct(key_hit, key_n),
        pct(blame_hit, blame_n),
        pct(hit, n)
    );

    if let Some(msg) = empty_run_error(results.len(), n) {
        eprintln!("{msg}");
        return 1;
    }
    if errors > 0 {
        return 1;
    }
    if let Some(path) = expect {
        let ts: Value = match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
        {
            Ok(v) => v,
            Err(e) => {
                eprintln!("读 {} 失败: {e}", path.display());
                return 1;
            }
        };
        let bad = compare_with_ts(&results, &ts);
        if !bad.is_empty() {
            eprintln!("[不一致] {} 处，前 10 处：", bad.len());
            for b in bad.iter().take(10) {
                eprintln!("  {b}");
            }
            return 1;
        }
        println!("与 TS 导出逐局逐人一致（{} 局）", results.len());
    }
    if let Some(path) = baseline {
        let prev_json = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()));
        let (prev, prev_mode, prev_fixes, prev_data) = match prev_json.and_then(|v| {
            let mode = v["mode"].as_str().map(str::to_string);
            let fixes = v["fixes"].as_str().map(str::to_string);
            let data = v["scoringData"].as_str().map(str::to_string);
            hits_from_json(&v).map(|h| (h, mode, fixes, data))
        }) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("读 {} 失败: {e}", path.display());
                return 1;
            }
        };
        if let Some(msg) = baseline_precheck_with_data(
            &prev,
            prev_mode.as_deref(),
            prev_fixes.as_deref(),
            prev_data.as_deref(),
            mode_name(mode),
            &fixes_name(fixes),
            &cur_data,
        ) {
            eprintln!("[baseline] {msg}");
            return 1;
        }
        let cur: Vec<Hits> = results
            .iter()
            .map(|g| Hits {
                id: g.id.clone(),
                key: g.key,
                blame: g.blame,
            })
            .collect();
        let ((pk, pkn), (pb, pbn)) = tally(&prev);
        println!(
            "[baseline] 之前：关键 {pk}/{pkn}  犯罪 {pb}/{pbn}  合计 {}/{}",
            pk + pb,
            pkn + pbn
        );
        println!(
            "[baseline] 现在：关键 {key_hit}/{key_n}  犯罪 {blame_hit}/{blame_n}  合计 {hit}/{n}"
        );
        let rep = baseline_compare(&prev, &cur);
        for c in &rep.changes {
            println!("  变化 {c}");
        }
        for s in &rep.structural {
            eprintln!("  [结构不同] {s}");
        }
        if rep.dropped {
            eprintln!("[baseline] 合计命中数下降");
        }
        if rep.failed() {
            return 1;
        }
        println!("[baseline] 通过（未下降，局与标注集合相同）");
    }
    // 所有检查（错误 / 空跑 / expect / baseline）都过了才写 --out：失败的跑不留下看着能当基线的文件；
    // 同时 --out 与 --baseline 指向同一文件时，基线先读后覆盖
    if let Some(path) = out {
        let body = out_body(
            &results,
            mode,
            fixes,
            &cur_data,
            (key_hit, key_n),
            (blame_hit, blame_n),
            &skipped_by_queue,
        );
        if let Err(e) = std::fs::write(&path, body.to_string()) {
            eprintln!("写 {} 失败: {e}", path.display());
            return 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(participant_id: i64, team_id: i64, total: f64) -> Row {
        Row {
            participant_id,
            team_id,
            total,
            label: String::new(),
        }
    }

    #[test]
    fn should_rank_within_team_with_ties_counting_as_first() {
        let rows = vec![
            row(1, 100, 0.5),
            row(2, 100, 0.5),
            row(3, 100, -1.0),
            row(6, 200, 9.0),
        ];
        let pick = |slot| Pick { slot, team_id: 100 };
        assert_eq!(team_rank(&rows, &pick(1), false), 1);
        assert_eq!(team_rank(&rows, &pick(2), false), 1);
        assert_eq!(team_rank(&rows, &pick(3), false), 3);
        assert_eq!(team_rank(&rows, &pick(3), true), 1);
        // 被选者不在名单：TS `undefined` 比较恒假 → 第 1
        assert_eq!(team_rank(&rows, &pick(9), true), 1);
    }

    #[test]
    fn should_strip_nulls_at_top_and_participant_level_only() {
        let mut v = json!({ "a": null, "b": 1, "participants": [{ "x": null, "y": 2, "z": { "k": null } }] });
        strip_nulls(&mut v);
        assert_eq!(
            v,
            json!({ "b": 1, "participants": [{ "y": 2, "z": { "k": null } }] })
        );
    }

    #[test]
    fn should_not_treat_nan_as_match_unless_both_nan() {
        assert!(totals_match(Some(1.0), 1.0 + 1e-10));
        assert!(!totals_match(Some(1.0), 1.1));
        assert!(!totals_match(Some(1.0), f64::NAN));
        assert!(!totals_match(None, 1.0));
        assert!(!totals_match(Some(f64::NAN), 1.0));
        assert!(totals_match(None, f64::NAN));
    }

    #[test]
    fn should_report_null_total_and_label_mismatch_in_compare_with_ts() {
        let mut r = row(1, 100, f64::NAN);
        r.label = "A".into();
        let g = GameResult {
            id: "g".into(),
            key: None,
            blame: None,
            rows: vec![r],
        };
        let ok = json!({ "games": [{ "id": "g", "key": null, "blame": null,
            "totals": [{ "participantId": 1, "total": null, "label": "A" }] }] });
        assert!(compare_with_ts(std::slice::from_ref(&g), &ok).is_empty());
        let null_vs_num = json!({ "games": [{ "id": "g", "key": null, "blame": null,
            "totals": [{ "participantId": 1, "total": 3.0, "label": "A" }] }] });
        assert_eq!(
            compare_with_ts(std::slice::from_ref(&g), &null_vs_num).len(),
            1
        );
        let bad_label = json!({ "games": [{ "id": "g", "key": null, "blame": null,
            "totals": [{ "participantId": 1, "total": null, "label": "B" }] }] });
        assert_eq!(compare_with_ts(&[g], &bad_label).len(), 1);
    }

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn should_reject_flags_without_value_and_unknown_flags() {
        assert!(parse_args(args(&["d", "--expect"])).is_err());
        assert!(parse_args(args(&["d", "--out"])).is_err());
        assert!(parse_args(args(&["d", "--baseline"])).is_err());
        assert!(parse_args(args(&["d", "--mode"])).is_err());
        assert!(parse_args(args(&["d", "--mode", "x"])).is_err());
        assert!(parse_args(args(&["d", "--bogus"])).is_err());
        assert!(parse_args(args(&["d", "e"])).is_err());
        let ok = parse_args(args(&[
            "d",
            "--out",
            "o",
            "--baseline",
            "b",
            "--mode",
            "app",
        ]))
        .unwrap();
        assert_eq!(ok.dir, Some(PathBuf::from("d")));
        assert_eq!(ok.out, Some(PathBuf::from("o")));
        assert_eq!(ok.baseline, Some(PathBuf::from("b")));
        assert_eq!(ok.mode, Some(Mode::App));
    }

    fn h(id: &str, key: Option<bool>, blame: Option<bool>) -> Hits {
        Hits {
            id: id.into(),
            key,
            blame,
        }
    }

    #[test]
    fn should_pass_baseline_when_equal_and_fail_when_total_drops() {
        let prev = vec![h("a", Some(true), Some(false)), h("b", Some(true), None)];
        let rep = baseline_compare(&prev, &prev);
        assert!(!rep.failed() && rep.changes.is_empty());
        // 掉一个命中
        let drop = vec![h("a", Some(false), Some(false)), h("b", Some(true), None)];
        let rep = baseline_compare(&prev, &drop);
        assert!(rep.dropped && rep.failed());
        assert_eq!(rep.changes, vec!["a key：命中 → 未中".to_string()]);
        // 一升一降，总数不降：只列变化，不失败
        let swap = vec![h("a", Some(false), Some(true)), h("b", Some(true), None)];
        let rep = baseline_compare(&prev, &swap);
        assert!(!rep.failed());
        assert_eq!(rep.changes.len(), 2);
    }

    #[test]
    fn should_fail_baseline_when_games_or_picks_differ() {
        let prev = vec![h("a", Some(true), None)];
        assert!(baseline_compare(&prev, &[h("z", Some(true), None)]).failed());
        assert!(baseline_compare(&prev, &[]).failed());
        assert!(baseline_compare(&prev, &[h("a", Some(true), Some(true))]).failed());
        assert!(baseline_compare(&prev, &[h("a", None, None)]).failed());
    }

    #[test]
    fn should_reject_empty_run_and_empty_baseline() {
        assert!(empty_run_error(0, 0).is_some());
        assert!(empty_run_error(3, 0).is_some());
        assert!(empty_run_error(0, 3).is_some());
        assert!(empty_run_error(3, 5).is_none());
        // 两边都空：基线前置检查必须拒绝，不能空过
        assert!(
            baseline_precheck(&[], Some("sgp-inputs"), Some("none"), "sgp-inputs", "p3-l1")
                .is_some()
        );
    }

    /// 空跑（0 局）退出码 1，且不写 --out，免得留下看着能当基线的文件
    #[test]
    fn should_not_write_out_file_when_run_fails() {
        let dir = std::env::temp_dir().join(format!("label_agreement_out_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("labels.json"), "[]").unwrap();
        let out = dir.join("out.json");
        let code = run(vec![
            dir.to_string_lossy().into_owned(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
        ]);
        let wrote = out.exists();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(code, 1);
        assert!(!wrote, "失败的跑不应留下 --out 文件");
    }

    #[test]
    fn should_reject_baseline_with_different_or_missing_mode() {
        let prev = vec![h("a", Some(true), None)];
        assert!(baseline_precheck(
            &prev,
            Some("sgp-inputs"),
            Some("none"),
            "sgp-inputs",
            "p3-l1"
        )
        .is_none());
        assert!(
            baseline_precheck(&prev, Some("app"), Some("none"), "sgp-inputs", "p3-l1").is_some()
        );
        assert!(baseline_precheck(&prev, None, Some("none"), "sgp-inputs", "p3-l1").is_some());
    }
    #[test]
    fn should_parse_fix_lists() {
        assert_eq!(parse_fixes("none"), Some(Fixes::NONE));
        assert_eq!(parse_fixes("all"), Some(Fixes::ALL));
        // 逐字段核对（不拿 ALL 比，再加字段后仍成立）
        for text in ["l1", "p3-l1", "l1,p3-l1"] {
            let f = parse_fixes(text).unwrap();
            assert!(f.p3_l1 && !f.p2_f2, "{text}");
        }
        for text in ["f2", "p2-f2", "f2,p2-f2"] {
            let f = parse_fixes(text).unwrap();
            assert!(f.p2_f2 && !f.p3_l1, "{text}");
        }
        for text in ["l1,f2", "p3-l1,p2-f2", "f2,l1"] {
            let f = parse_fixes(text).unwrap();
            assert!(f.p3_l1 && f.p2_f2, "{text}");
        }
        assert_eq!(parse_fixes("p3-l1,p2-f2"), Some(Fixes::ALL));
        assert_eq!(parse_fixes("p9-x"), None);
        assert_eq!(parse_fixes(""), None);
        assert_eq!(parse_fixes("none,l1"), None, "none / all 不与编号混用");
        assert_eq!(parse_fixes("f3"), None);
        assert_eq!(parse_fixes("p2-f2,bogus"), None);
    }

    #[test]
    fn should_parse_fixes_flag_and_reject_bad_values() {
        assert_eq!(
            parse_args(args(&["d", "--fixes", "none"])).unwrap().fixes,
            Some(Fixes::NONE)
        );
        assert_eq!(
            parse_args(args(&["d", "--fixes", "l1"]))
                .unwrap()
                .fixes
                .map(|f| f.p3_l1),
            Some(true)
        );
        assert_eq!(parse_args(args(&["d"])).unwrap().fixes, None);
        assert!(parse_args(args(&["d", "--fixes"])).is_err());
        assert!(parse_args(args(&["d", "--fixes", "bogus"])).is_err());
        assert_eq!(
            parse_args(args(&["d", "--fixes", "f2"]))
                .unwrap()
                .fixes
                .map(|f| (f.p3_l1, f.p2_f2)),
            Some((false, true))
        );
        assert_eq!(
            parse_args(args(&["d", "--fixes", "all"])).unwrap().fixes,
            Some(Fixes::ALL)
        );
    }

    /// I3：`--expect` 是 TS 对拍模式
    #[test]
    fn should_force_none_fixes_in_expect_mode() {
        assert_eq!(resolve_fixes(true, None), Ok(Fixes::NONE));
        assert_eq!(resolve_fixes(true, Some(Fixes::NONE)), Ok(Fixes::NONE));
        assert!(resolve_fixes(true, Some(Fixes::ALL)).is_err());
        assert!(resolve_fixes(true, parse_fixes("l1")).is_err());
        assert!(resolve_fixes(true, parse_fixes("f2")).is_err());
        assert_eq!(resolve_fixes(false, None), Ok(Fixes::ALL));
        assert_eq!(resolve_fixes(false, Some(Fixes::NONE)), Ok(Fixes::NONE));
    }

    /// I3：`--expect --fixes l1` 经 `run` 退出码 2（在读任何数据前就拒绝）
    #[test]
    fn should_exit_2_for_expect_with_non_none_fixes() {
        let code = run(args(&["d", "--expect", "e", "--fixes", "l1"]));
        assert_eq!(code, 2);
    }

    #[test]
    fn should_write_fixes_into_out_body() {
        let skipped = Default::default();
        let body =
            |f: Fixes| out_body(&[], Mode::SgpInputs, f, "builtin", (0, 0), (0, 0), &skipped);
        assert_eq!(body(Fixes::NONE)["fixes"], "none");
        assert_eq!(body(Fixes::ALL)["fixes"], "p3-l1,p2-f2");
        assert_eq!(body(parse_fixes("l1").unwrap())["fixes"], "p3-l1");
        assert_eq!(body(parse_fixes("f2").unwrap())["fixes"], "p2-f2");
        // 写出的名字都能被 parse_fixes 读回（baseline_precheck 靠它认已知名字）
        for f in ["none", "l1", "f2", "all"].map(|t| parse_fixes(t).unwrap()) {
            assert_eq!(parse_fixes(&fixes_name(f)), Some(f));
        }
        assert_eq!(fixes_name(Fixes::NONE), "none");
    }

    /// 基线与本次修复开关相同（自比自）、或基线没记 fixes，一律拒绝
    #[test]
    fn should_reject_baseline_with_same_or_missing_fixes() {
        let prev = vec![h("a", Some(true), None)];
        let pre = |pf: Option<&str>, cf: &str| {
            baseline_precheck(&prev, Some("sgp-inputs"), pf, "sgp-inputs", cf)
        };
        assert!(pre(Some("none"), "p3-l1").is_none());
        assert!(pre(Some("p3-l1"), "none").is_none());
        assert!(pre(Some("none"), "none").is_some());
        assert!(pre(Some("p3-l1"), "p3-l1").is_some());
        assert!(pre(Some("p3-l1"), "p3-l1,p2-f2").is_some());
        assert!(pre(Some("p3-l1,p2-f2"), "p3-l1,p2-f2").is_some());
        // 顺序 / 别名不同但开关相同，也算自比自
        assert!(pre(Some("p2-f2,p3-l1"), "p3-l1,p2-f2").is_some());
        assert!(pre(Some("all"), "p3-l1,p2-f2").is_some());
        assert!(pre(Some("l1"), "p3-l1").is_some());
        assert!(pre(Some("p2-f2"), "none").is_some());
        assert!(pre(None, "p3-l1").is_some());
        // M5：基线 fixes 值必须是已知名字
        assert!(pre(Some("bogus"), "p3-l1").is_some());
        assert!(pre(Some("p3-l1,f9"), "none").is_some());
        assert!(pre(Some(""), "none").is_some());
    }

    /// 换基准复测：数据不同则 fixes 必须相同（一次只变一个因素）；数据相同则按原规则；基线没记数据一律拒绝
    #[test]
    fn should_require_same_fixes_when_scoring_data_differs() {
        let prev = vec![h("a", Some(true), None)];
        let pre = |pd: Option<&str>, pf: Option<&str>, cf: &str, cd: &str| {
            baseline_precheck_with_data(&prev, Some("app"), pf, pd, "app", cf, cd)
        };
        // 数据不同、fixes 相同：通过
        assert!(pre(Some("r0|r0"), Some("p3-l1,p2-f2"), "p3-l1,p2-f2", "r1|r1").is_none());
        assert!(pre(Some("r0|r0"), Some("all"), "p3-l1,p2-f2", "r1|r1").is_none());
        // 数据不同、fixes 也不同：两个因素同时变，拒绝
        assert!(pre(Some("r0|r0"), Some("none"), "p3-l1,p2-f2", "r1|r1").is_some());
        // 数据不同但基线缺 fixes / fixes 无法识别：拒绝
        assert!(pre(Some("r0|r0"), None, "p3-l1,p2-f2", "r1|r1").is_some());
        assert!(pre(Some("r0|r0"), Some("bogus"), "p3-l1,p2-f2", "r1|r1").is_some());
        // 数据相同：原规则（fixes 相同即自比自）
        assert!(pre(Some("r0|r0"), Some("p3-l1,p2-f2"), "p3-l1,p2-f2", "r0|r0").is_some());
        assert!(pre(Some("r0|r0"), Some("none"), "p3-l1,p2-f2", "r0|r0").is_none());
        // 基线没记数据：一律拒绝（含 fixes 本可通过的组合）
        assert!(pre(None, Some("p3-l1,p2-f2"), "p3-l1,p2-f2", "r1|r1").is_some());
        assert!(pre(None, Some("none"), "p3-l1,p2-f2", "r1|r1")
            .unwrap()
            .contains("缺 scoringData"));
        assert!(pre(None, Some("none"), "p3-l1,p2-f2", "r0|r0")
            .unwrap()
            .contains("缺 scoringData"));
        // 空基线、mode 不同：照样拒绝
        assert!(baseline_precheck_with_data(
            &[],
            Some("app"),
            Some("all"),
            Some("r0|r0"),
            "app",
            "all",
            "r1|r1"
        )
        .is_some());
        assert!(baseline_precheck_with_data(
            &prev,
            Some("sgp-inputs"),
            Some("all"),
            Some("r0|r0"),
            "app",
            "all",
            "r1|r1"
        )
        .is_some());
    }

    /// 任一份 JSON 缺 `meta.builtAt` 就无法识别数据身份：报错而不是拼出 "?"
    #[test]
    fn should_error_when_built_at_is_missing() {
        let mut d = DEFAULT_SCORING_DATA.clone();
        d.baseline.meta = json!({});
        assert!(data_id(&d).unwrap_err().contains("baseline.json"));
        let mut d = DEFAULT_SCORING_DATA.clone();
        d.thresholds.meta = Value::Null;
        assert!(data_id(&d).unwrap_err().contains("thresholds.json"));
    }

    #[test]
    fn should_parse_scoring_data_flag_and_name_data_by_built_at() {
        assert_eq!(
            parse_args(args(&["d", "--scoring-data", "x"]))
                .unwrap()
                .scoring_data,
            Some(PathBuf::from("x"))
        );
        assert!(parse_args(args(&["d", "--scoring-data"])).is_err());
        let id = data_id(&DEFAULT_SCORING_DATA).unwrap();
        assert!(id.contains('|') && !id.contains('?'), "{id}");
        let skipped = Default::default();
        let body = out_body(&[], Mode::App, Fixes::ALL, &id, (0, 0), (0, 0), &skipped);
        assert_eq!(body["scoringData"], id.as_str());
    }
}
