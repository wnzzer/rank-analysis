//! # 语料读取（TS `scripts/baseline/corpus.ts#parseGamesJsonl` + `pipeline.ts#loadCorpus`）
//!
//! `games.jsonl`（`collect.mjs` / `baseline_collect` 写出的 SUMMARY 精简行）+ `details/<gameId>.json.gz`（SGP DETAILS 原样）→
//! [`CorpusGame`]。两种装配口径（[`InputMode`]）：
//!
//! - `ts-compat`：`scoring_inputs_from_summary`（TS `toScoringInputs` 的镜像：原始 `teamPosition`、地图写死、名字为空），R₀ 对拍用
//! - `app`：`from_sgp` → `build_snapshot` → `build_snapshot_timeline` → `snapshot_scoring_inputs`，即 `analyze` 的装配（分路解析、地图取 SUMMARY）
//!
//! 坏行、坏 gz、写了一半的文件一律按 TS 口径跳过并计数（[`CorpusStats`]）；DETAILS 必须带 `json` 包装（TS 取 `raw.json`）

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use serde_json::Value;

use crate::lcu::api::timeline::{slim_from_raw, RawDetails, SlimTimeline};
use crate::match_analysis::input::{from_sgp, NameTable, SgpSummary};
use crate::match_analysis::scoring::score::{
    scoring_inputs_from_summary, snapshot_scoring_inputs, PlayerScoringInput, ScoringContext,
    LANED_QUEUES,
};
use crate::match_analysis::{build_snapshot, build_snapshot_timeline, LabelMode};

/// 收进基准的队列（TS `CORPUS_QUEUES`）
pub const CORPUS_QUEUES: [i64; 4] = [420, 440, 450, 2400];
/// 时长下限（TS `MIN_DURATION_SEC`）
pub const MIN_DURATION_SEC: i64 = 300;

/// 打分输入的装配口径
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    /// TS `toScoringInputs` 镜像（R₀ 对拍）
    TsCompat,
    /// app 复盘的装配（R₁ 起的默认）
    App,
}

impl InputMode {
    /// 命令行值 `ts-compat` / `app`
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ts-compat" => Some(Self::TsCompat),
            "app" => Some(Self::App),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TsCompat => "ts-compat",
            Self::App => "app",
        }
    }

    /// 打分用的修复开关：ts-compat 与 TS 同（`LabelMode::Legacy`，标签为 TS 原判定）；app 为生产（`LabelMode::Current`）。
    /// 基准与阈值只看总分与分项，不受开关影响；标签分布受影响
    pub fn labels(self) -> LabelMode {
        match self {
            Self::TsCompat => LabelMode::Legacy,
            Self::App => LabelMode::Current,
        }
    }
}

/// `games.jsonl` 的一行：SUMMARY 精简版 + 行里的 `gameVersion`（`SgpSummary` 不含）
#[derive(Debug, Clone)]
pub struct SummaryLine {
    pub summary: SgpSummary,
    pub game_version: String,
}

/// 解析计数（TS 不区分原因，这里分开计以便核对）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParseStats {
    /// 非空行数
    pub lines: usize,
    /// 不是合法 JSON（含写了一半的末行）
    pub bad_json: usize,
    /// 缺数字 `gameId`，或字段类型不符
    pub bad_shape: usize,
    pub duplicate: usize,
    pub other_queue: usize,
    pub too_short: usize,
    pub too_few_players: usize,
}

/// 去掉顶层与 `participants[*]` 里值为 null 的键（null 交给 serde 默认值；同原 `label_freq`）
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

/// TS `parseGamesJsonl`：跳过坏行 / 半行、缺数字 gameId、重复 gameId、非目标队列、不足 300 秒、人数 < 2 的行。
/// 判定顺序同 TS：重复检查在队列 / 时长 / 人数之前，通过全部检查才记入已见集合
pub fn parse_games_jsonl(text: &str) -> (Vec<SummaryLine>, ParseStats) {
    let mut seen: HashSet<i64> = HashSet::new();
    let mut out = Vec::new();
    let mut st = ParseStats::default();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        st.lines += 1;
        let Ok(mut v) = serde_json::from_str::<Value>(line) else {
            st.bad_json += 1;
            continue;
        };
        let Some(game_id) = v.get("gameId").and_then(Value::as_i64) else {
            st.bad_shape += 1;
            continue;
        };
        if seen.contains(&game_id) {
            st.duplicate += 1;
            continue;
        }
        let game_version = v
            .get("gameVersion")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        strip_nulls(&mut v);
        let Ok(summary) = serde_json::from_value::<SgpSummary>(v) else {
            st.bad_shape += 1;
            continue;
        };
        if !CORPUS_QUEUES.contains(&summary.queue_id) {
            st.other_queue += 1;
            continue;
        }
        if summary.game_duration < MIN_DURATION_SEC {
            st.too_short += 1;
            continue;
        }
        if summary.participants.len() < 2 {
            st.too_few_players += 1;
            continue;
        }
        seen.insert(game_id);
        out.push(SummaryLine {
            summary,
            game_version,
        });
    }
    (out, st)
}

/// 读一份 DETAILS gz → 裁剪时间线（TS `slimFromDetails(JSON.parse(gunzip(…)).json)`）。
/// 读不了、gz 坏、JSON 坏、缺 `json` 包装一律 `None`（TS 抛错后被 catch，当作没有）
pub fn read_details_gz(path: &Path) -> Option<SlimTimeline> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    GzDecoder::new(file).read_to_string(&mut text).ok()?;
    let raw: RawDetails = serde_json::from_str(&text).ok()?;
    Some(slim_from_raw(raw.json, &HashMap::new()))
}

/// 一局语料：终局口径输入 + （有可用时间线时）时间线口径输入（TS `CorpusGame`）
#[derive(Debug, Clone, PartialEq)]
pub struct CorpusGame {
    pub queue_id: i64,
    pub game_version: String,
    /// 打分上下文：ts-compat 的 `has_lanes` 为「队列 ∈ 420 / 440」；app 取快照的 `mode_context`
    pub ctx: ScoringContext,
    /// (participantId, kills, deaths, assists)，SUMMARY 原值，顺序同 SUMMARY（标签分布的 KDA 用）
    pub kda: Vec<(i64, i64, i64, i64)>,
    pub end: Vec<PlayerScoringInput>,
    pub tl: Option<Vec<PlayerScoringInput>>,
}

/// 一局 SUMMARY（+ 同源 DETAILS 裁剪时间线）→ 语料局
pub fn corpus_game(line: &SummaryLine, slim: Option<&SlimTimeline>, mode: InputMode) -> CorpusGame {
    let g = &line.summary;
    let kda = g
        .participants
        .iter()
        .map(|p| (p.participant_id, p.kills, p.deaths, p.assists))
        .collect();
    let (ctx, end, tl) = match mode {
        InputMode::TsCompat => {
            let ctx = ScoringContext {
                queue_id: g.queue_id,
                has_lanes: LANED_QUEUES.contains(&g.queue_id),
            };
            let end = scoring_inputs_from_summary(g, None).inputs;
            let tl = slim.map(|s| scoring_inputs_from_summary(g, Some(s)).inputs);
            (ctx, end, tl)
        }
        InputMode::App => {
            let names = NameTable::default();
            let input = from_sgp(g, None, &names);
            let snap = build_snapshot(&input);
            let ctx = ScoringContext {
                queue_id: snap.queue_id,
                has_lanes: snap.mode_context.has_lanes,
            };
            let end = snapshot_scoring_inputs(&snap, None);
            // 与 analyze 同：时间线段为 None（卡片为空）时按无时间线
            let tl = slim.and_then(|s| {
                let input = from_sgp(g, Some(s), &names);
                let snap = build_snapshot(&input);
                let t = build_snapshot_timeline(&input, &snap)?;
                Some(snapshot_scoring_inputs(&snap, Some(&t)))
            });
            (ctx, end, tl)
        }
    };
    CorpusGame {
        queue_id: g.queue_id,
        game_version: line.game_version.clone(),
        ctx,
        kda,
        end,
        tl,
    }
}

/// 读语料时的过滤（TS 在 `loadCorpus` 之后 `filter`，这里提前做，结果相同、省内存）
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    /// 只要这些队列（dist 只要 420）
    pub queues: Option<Vec<i64>>,
    /// 只要该版本及以后（TS `BASELINE_MIN_VERSION`）
    pub min_version: Option<String>,
    /// 只要有可解析 DETAILS 的局（P3-L1 频率核对）
    pub require_details: bool,
    /// 凑够这么多局就停（按文件顺序）
    pub limit: Option<usize>,
}

/// 读语料计数
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CorpusStats {
    pub parse: ParseStats,
    /// `details/` 下的文件数
    pub details_files: usize,
    pub details_ok: usize,
    pub details_bad: usize,
    /// 被 [`LoadOptions`] 滤掉的局数
    pub filtered_out: usize,
}

impl CorpusStats {
    /// 一行摘要（只有计数）
    pub fn describe(&self) -> String {
        let p = &self.parse;
        format!(
            "games.jsonl {} 行：坏行 {}、形状不符 {}、重复 {}、非目标队列 {}、不足 5 分钟 {}、人数不足 2 {}；DETAILS 文件 {}，可解析 {}、损坏 / 缺包装 {}；按条件滤掉 {} 局",
            p.lines,
            p.bad_json,
            p.bad_shape,
            p.duplicate,
            p.other_queue,
            p.too_short,
            p.too_few_players,
            self.details_files,
            self.details_ok,
            self.details_bad,
            self.filtered_out
        )
    }
}

/// 一份语料
#[derive(Debug, Clone)]
pub struct Corpus {
    pub games: Vec<CorpusGame>,
    pub stats: CorpusStats,
}

/// 读语料（TS `loadCorpus`）：`<raw>/games.jsonl` + `<raw>/details/<gameId>.json.gz`；顺序同文件
pub fn load_corpus(raw_dir: &Path, mode: InputMode, opts: &LoadOptions) -> Result<Corpus, String> {
    let text = std::fs::read_to_string(raw_dir.join("games.jsonl"))
        .map_err(|e| format!("读 games.jsonl 失败: {e}"))?;
    let (lines, parse) = parse_games_jsonl(&text);
    drop(text);
    let details_dir: PathBuf = raw_dir.join("details");
    let have: HashSet<String> = std::fs::read_dir(&details_dir)
        .map(|it| {
            it.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let mut stats = CorpusStats {
        parse,
        details_files: have.len(),
        ..CorpusStats::default()
    };
    let mut games = Vec::new();
    for line in &lines {
        if opts.limit.is_some_and(|n| games.len() >= n) {
            break;
        }
        let queue_ok = opts
            .queues
            .as_ref()
            .is_none_or(|q| q.contains(&line.summary.queue_id));
        let version_ok = opts
            .min_version
            .as_deref()
            .is_none_or(|m| version_at_least(&line.game_version, m));
        if !queue_ok || !version_ok {
            stats.filtered_out += 1;
            continue;
        }
        let file = format!("{}.json.gz", line.summary.game_id);
        let slim = if have.contains(&file) {
            let s = read_details_gz(&details_dir.join(&file));
            if s.is_some() {
                stats.details_ok += 1;
            } else {
                stats.details_bad += 1;
            }
            s
        } else {
            None
        };
        if opts.require_details && slim.is_none() {
            stats.filtered_out += 1;
            continue;
        }
        games.push(corpus_game(line, slim.as_ref(), mode));
    }
    Ok(Corpus { games, stats })
}

/// 版本号是否 ≥ 下限（TS `versionAtLeast`）：逐段 `Number()` 比较，版本缺的段按 0；空段为 0，非数字为 NaN（比较恒假）
pub fn version_at_least(version: &str, min: &str) -> bool {
    let num = |s: &str| -> f64 {
        let t = s.trim();
        if t.is_empty() {
            0.0
        } else {
            t.parse().unwrap_or(f64::NAN)
        }
    };
    let a: Vec<f64> = version.split('.').map(num).collect();
    for (i, seg) in min.split('.').enumerate() {
        let b = num(seg);
        let x = a.get(i).copied().unwrap_or(0.0);
        if x != b {
            return x > b;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::position::TeamPosition;
    use crate::match_analysis::scoring::metrics::Metric;
    use serde_json::json;
    use std::io::Write;

    /// TS corpus.spec 的 `part`
    fn part(pid: i64) -> Value {
        json!({
            "participantId": pid,
            "teamId": if pid <= 5 { 100 } else { 200 },
            "puuid": format!("p{pid}"),
            "championId": pid,
            "win": pid <= 5,
            "kills": 2, "deaths": 1, "assists": 3,
            "totalDamageDealtToChampions": 12000,
            "goldEarned": 6000,
            "totalMinionsKilled": 100, "neutralMinionsKilled": 20,
            "visionScore": 15, "damageDealtToObjectives": 3000, "timeCCingOthers": 10,
            "teamPosition": (["TOP", "JUNGLE", "MIDDLE", "BOTTOM", "UTILITY"][((pid - 1) % 5) as usize]),
        })
    }

    /// TS corpus.spec 的 `g`
    fn g(game_id: i64, queue_id: i64, duration: i64) -> Value {
        json!({
            "gameId": game_id, "platformId": "TJ100", "queueId": queue_id,
            "gameDuration": duration, "gameVersion": "16.22.836.1077",
            "participants": (1..=10).map(part).collect::<Vec<_>>(),
        })
    }

    fn line(game_id: i64, queue_id: i64) -> SummaryLine {
        let (mut v, _) = parse_games_jsonl(&g(game_id, queue_id, 1200).to_string());
        v.remove(0)
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bb-corpus-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("details")).unwrap();
        d
    }

    fn gz(path: &Path, bytes: &[u8]) {
        let mut e = flate2::write::GzEncoder::new(
            std::fs::File::create(path).unwrap(),
            flate2::Compression::default(),
        );
        e.write_all(bytes).unwrap();
        e.finish().unwrap();
    }

    /// TS corpus.spec：跳过半行 / 坏行、重复 gameId、非目标队列与 <5 分钟局
    #[test]
    fn should_skip_bad_duplicate_off_queue_and_short_lines() {
        let text = [
            g(1, 420, 1200).to_string(),
            g(1, 420, 1200).to_string(),
            g(2, 1700, 1200).to_string(),
            g(3, 420, 200).to_string(),
            "not json".to_string(),
            g(4, 450, 1200).to_string(),
            g(5, 420, 1200).to_string()[..50].to_string(),
        ]
        .join("\n");
        let (games, st) = parse_games_jsonl(&text);
        let ids: Vec<i64> = games.iter().map(|x| x.summary.game_id).collect();
        assert_eq!(ids, vec![1, 4]);
        assert_eq!(
            st,
            ParseStats {
                lines: 7,
                bad_json: 2,
                duplicate: 1,
                other_queue: 1,
                too_short: 1,
                ..ParseStats::default()
            }
        );
    }

    /// 人数 < 2 的局计入 `too_few_players`，不进语料
    #[test]
    fn should_skip_games_with_fewer_than_two_participants() {
        let mut one = g(1, 420, 1200);
        one["participants"] = json!([part(1)]);
        let text = [one.to_string(), g(2, 420, 1200).to_string()].join("\n");
        let (games, st) = parse_games_jsonl(&text);
        let ids: Vec<i64> = games.iter().map(|x| x.summary.game_id).collect();
        assert_eq!(ids, vec![2]);
        assert_eq!((st.lines, st.too_few_players), (2, 1));
    }

    /// 先因时长被拒、后出现同 gameId 的合格行：后者保留（TS 的 `seen` 只在接受时更新）
    #[test]
    fn should_keep_valid_line_after_rejected_line_with_same_game_id() {
        let text = [g(9, 420, 200).to_string(), g(9, 420, 1200).to_string()].join("\n");
        let (games, st) = parse_games_jsonl(&text);
        assert_eq!(games.len(), 1);
        assert_eq!((st.too_short, st.duplicate), (1, 0));
    }

    /// DETAILS gz 是合法 JSON 但没有 `json` 包装：当作没有时间线，局本身保留
    #[test]
    fn should_treat_unwrapped_details_as_no_timeline_but_keep_game() {
        let dir = tmp("unwrapped");
        std::fs::write(dir.join("games.jsonl"), g(21, 420, 1200).to_string()).unwrap();
        let wrapped: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/sgp_details_sample.json"
        ))
        .unwrap();
        let inner = wrapped.get("json").expect("夹具带 json 包装").to_string();
        gz(&dir.join("details/21.json.gz"), inner.as_bytes());
        let c = load_corpus(&dir, InputMode::TsCompat, &LoadOptions::default()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(c.games.len(), 1);
        assert_eq!(c.games[0].tl, None);
        assert_eq!((c.stats.details_ok, c.stats.details_bad), (0, 1));
    }

    #[test]
    fn should_keep_game_version_strip_nulls_and_reject_non_numeric_game_id() {
        let mut v = g(7, 420, 1200);
        v["participants"][0]["visionScore"] = Value::Null;
        v["participants"][0]["summoner1Id"] = Value::Null;
        let text = [
            v.to_string(),
            json!({ "gameId": "8", "queueId": 420 }).to_string(),
            json!({ "queueId": 420 }).to_string(),
        ]
        .join("\n");
        let (games, st) = parse_games_jsonl(&text);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].game_version, "16.22.836.1077");
        assert_eq!(games[0].summary.participants[0].vision_score, None);
        assert_eq!(st.bad_shape, 2);
    }

    /// TS corpus.spec：终局指标、位置与胜负；无分路队列位置为未知
    #[test]
    fn should_build_ts_compat_inputs_like_to_scoring_inputs() {
        let c = corpus_game(&line(1, 420), None, InputMode::TsCompat);
        assert_eq!(c.end.len(), 10);
        assert!(c.tl.is_none());
        assert!(c.ctx.has_lanes);
        let p1 = &c.end[0];
        assert_eq!(p1.position, TeamPosition::Top);
        assert!(p1.win);
        assert!(p1.timeline.is_none() && p1.deaths.is_none());
        assert!((p1.end.get(Metric::Gpm).unwrap() - 300.0).abs() < 1e-9);
        assert!((p1.end.get(Metric::KillParticipation).unwrap() - 0.5).abs() < 1e-9);
        assert!((p1.end.get(Metric::ObjectiveDamagePerMin).unwrap() - 150.0).abs() < 1e-9);
        assert_eq!(c.kda[0], (1, 2, 1, 3));
        let aram = corpus_game(&line(4, 450), None, InputMode::TsCompat);
        assert_eq!(aram.end[0].position, TeamPosition::Unknown);
        assert!(!aram.ctx.has_lanes);
    }

    #[test]
    fn should_build_app_inputs_through_snapshot() {
        let c = corpus_game(&line(1, 420), None, InputMode::App);
        assert_eq!(c.end.len(), 10);
        assert!(c.ctx.has_lanes);
        assert_eq!(c.ctx.queue_id, 420);
        assert_eq!(c.end[0].position, TeamPosition::Top);
        assert!(c.tl.is_none());
    }

    #[test]
    fn should_map_input_modes() {
        assert_eq!(InputMode::parse("ts-compat"), Some(InputMode::TsCompat));
        assert_eq!(InputMode::parse("app"), Some(InputMode::App));
        assert_eq!(InputMode::parse("x"), None);
        assert_eq!(InputMode::App.as_str(), "app");
        assert_eq!(InputMode::TsCompat.labels(), LabelMode::Legacy);
        assert_eq!(InputMode::App.labels(), LabelMode::Current);
    }

    #[test]
    fn should_load_corpus_with_details_and_count_corrupt_gz() {
        let dir = tmp("load");
        let text = [g(11, 420, 1200).to_string(), g(12, 420, 1200).to_string()].join("\n");
        std::fs::write(dir.join("games.jsonl"), text).unwrap();
        gz(
            &dir.join("details/11.json.gz"),
            include_str!("../../../tests/fixtures/sgp_details_sample.json").as_bytes(),
        );
        std::fs::write(dir.join("details/12.json.gz"), b"not gzip").unwrap();
        for mode in [InputMode::TsCompat, InputMode::App] {
            let c = load_corpus(&dir, mode, &LoadOptions::default()).unwrap();
            assert_eq!(c.games.len(), 2);
            assert_eq!(c.stats.details_files, 2);
            assert_eq!((c.stats.details_ok, c.stats.details_bad), (1, 1));
            assert_eq!(c.games[1].tl, None, "坏 gz 当作没有 DETAILS");
            if mode == InputMode::TsCompat {
                assert_eq!(c.games[0].tl.as_ref().map(Vec::len), Some(10));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn should_filter_by_queue_version_details_and_limit() {
        let dir = tmp("filter");
        let mut old = g(23, 420, 1200);
        old["gameVersion"] = json!("16.9.1.1");
        let text = [
            g(21, 420, 1200).to_string(),
            g(22, 440, 1200).to_string(),
            old.to_string(),
            g(24, 420, 1200).to_string(),
        ]
        .join("\n");
        std::fs::write(dir.join("games.jsonl"), text).unwrap();
        gz(
            &dir.join("details/24.json.gz"),
            include_str!("../../../tests/fixtures/sgp_details_sample.json").as_bytes(),
        );
        let only_420 = LoadOptions {
            queues: Some(vec![420]),
            ..LoadOptions::default()
        };
        assert_eq!(
            load_corpus(&dir, InputMode::TsCompat, &only_420)
                .unwrap()
                .games
                .len(),
            3
        );
        let recent = LoadOptions {
            min_version: Some("16.14".into()),
            ..LoadOptions::default()
        };
        let c = load_corpus(&dir, InputMode::TsCompat, &recent).unwrap();
        assert_eq!(c.games.len(), 3);
        assert_eq!(c.stats.filtered_out, 1);
        let with_details = LoadOptions {
            require_details: true,
            ..LoadOptions::default()
        };
        assert_eq!(
            load_corpus(&dir, InputMode::TsCompat, &with_details)
                .unwrap()
                .games
                .len(),
            1
        );
        let first_two = LoadOptions {
            limit: Some(2),
            ..LoadOptions::default()
        };
        assert_eq!(
            load_corpus(&dir, InputMode::TsCompat, &first_two)
                .unwrap()
                .games
                .len(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// TS sanity.eval `versionAtLeast`：逐段数值比较，缺段按 0
    #[test]
    fn should_compare_versions_like_ts() {
        assert!(version_at_least("16.14.123.456", "16.14"));
        assert!(version_at_least("16.22.1", "16.14"));
        assert!(!version_at_least("16.9.1", "16.14"));
        assert!(!version_at_least("15.24.1", "16.1"));
        assert!(!version_at_least("16", "16.1"));
        assert!(version_at_least("16.1", "16"));
    }
}
