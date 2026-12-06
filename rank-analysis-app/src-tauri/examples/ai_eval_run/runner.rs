//! ai_eval_run 的可测部分：参数、模型解析、任务规划、续跑、并发 3、逐行落盘。
//! 提示词与生产 `run_review` 同口径（`prepare_matches_production_run_review` 测试锁死）。

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use futures::future::BoxFuture;
use futures::StreamExt;
use serde_json::Value;

use rank_analysis_lib::ai_model::{pick_model, AiProvider, ModelOverrides};
use rank_analysis_lib::ai_review::eval::corpus::{
    Corpus, DEFAULT_FIXTURES_DIR, DEFAULT_RESULTS_DIR,
};
use rank_analysis_lib::ai_review::eval::metrics::CardRef;
use rank_analysis_lib::ai_review::eval::results::{results_file, ResultRow, RunRow};
use rank_analysis_lib::ai_review::eval::CliArgs;
use rank_analysis_lib::ai_review::prompt::attribution::{build_scored_attribution, Attribution};
use rank_analysis_lib::ai_review::prompt::profile::RecentProfile;
use rank_analysis_lib::ai_review::prompt::{
    build_user_prompt, PromptMaterial, STAGE2_SYSTEM_PROMPT,
};
use rank_analysis_lib::ai_review::{
    AI_REVIEW_FIXES, MATCH_CRITIQUE_FALLBACK, MATCH_CRITIQUE_SCENE, MATCH_CRITIQUE_SCENE_ONLY,
    REMAKE_MAX_SECONDS,
};
use rank_analysis_lib::lcu::api::timeline::SlimTimeline;
use rank_analysis_lib::match_analysis::input::LcuGame;
use rank_analysis_lib::match_analysis::js::u16_len;
use rank_analysis_lib::match_analysis::scoring::baseline::DEFAULT_SCORING_DATA;
use rank_analysis_lib::match_analysis::timeline::{visible_cards, ReviewMode};
use rank_analysis_lib::match_analysis::{analyze_with_data, from_lcu, NameTable};

/// 并发数（同 TS `CONCURRENCY`）
pub const CONCURRENCY: usize = 3;
/// 远程模型配置（相对 `src-tauri/`，同 TS `../../../data/ai-config.json` 相对 `scripts/ai-eval/`）
pub const AI_CONFIG_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/ai-config.json");
/// 已知变体：S = 带时间线，S0 = 不带
pub const VARIANTS: [&str; 2] = ["S", "S0"];
const MODES: [&str; 2] = ["overview", "player"];

pub const VALUE_KEYS: &[&str] = &[
    "variants",
    "runs",
    "limit",
    "tag",
    "model",
    "fixtures",
    "results",
    "worker-url",
];
pub const FLAG_KEYS: &[&str] = &["fresh"];
pub const USAGE: &str = "用法：ai_eval_run [--variants S,S0] [--runs 2] [--limit N] [--tag T] [--model M] [--fixtures <dir>] [--results <dir>] [--fresh] [--worker-url <url>]";

/// 模型调用（真实实现见 main.rs：DashScope 直连走 `stream_chat`，否则 worker 中转）
pub trait EvalModel: Send + Sync {
    fn call<'a>(
        &'a self,
        model: &'a str,
        system: &'a str,
        user: &'a str,
    ) -> BoxFuture<'a, Result<String, String>>;
}

/// 一次运行的参数（替代 TS 的 `EVAL_*` 环境变量）
#[derive(Debug, Clone)]
pub struct RunConfig {
    pub fixtures: PathBuf,
    pub results: PathBuf,
    pub variants: Vec<String>,
    pub runs: u32,
    pub limit: usize,
    pub tag: String,
    pub model: String,
    pub fresh: bool,
    pub concurrency: usize,
}

/// 一次运行的计数（`planned` = 变体 × 局 × 轮次 × 模式；其余为其中各去向）
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RunStats {
    pub planned: usize,
    pub done_before: usize,
    pub remakes: usize,
    pub no_timeline: usize,
    pub bad_games: usize,
    pub ok: usize,
    pub failed: usize,
    /// 续跑开跑前从结果文件移除的失败行 + 坏行
    pub dropped_lines: usize,
}

/// 一个（局, 模式, 是否带时间线）喂给模型的全部材料
#[derive(Debug, Clone)]
pub struct Prepared {
    pub queue_id: i64,
    pub attribution: Attribution,
    pub prompt: String,
    pub card_ids: Vec<String>,
    pub cards: Vec<CardRef>,
    pub s1_ms: u64,
}

/// 提示词与可见卡片（同生产 `run_review`：`AI_REVIEW_FIXES` + 入库基准，同一份 `MatchAnalysis` 出归因与提示词；
/// 本人按 puuid；整局 / 单人都传本人 participantId，同 TS 运行器）
pub fn prepare(
    game: &LcuGame,
    slim: Option<&SlimTimeline>,
    names: &NameTable,
    mode: ReviewMode,
) -> Prepared {
    let input = from_lcu(game, slim, names, game.queried_puuid());
    let analysis = analyze_with_data(&input, AI_REVIEW_FIXES, &DEFAULT_SCORING_DATA);
    let me = analysis
        .snapshot
        .players
        .iter()
        .find(|p| p.is_me)
        .map(|p| p.participant_id);
    // s1Ms 只计 build_scored_attribution 的一次耗时；同一（局, 模式, 变体）的多轮共用这份准备结果，
    // 所以各轮 s1Ms 相同（缓存，不逐轮重算）
    let t0 = Instant::now();
    let attribution = build_scored_attribution(&analysis, &DEFAULT_SCORING_DATA);
    let s1_ms = t0.elapsed().as_millis() as u64;
    let (card_ids, cards) = match analysis.timeline.as_ref() {
        Some(t) => (
            t.cards.iter().map(|c| c.id.clone()).collect(),
            visible_cards(&t.cards, mode, me, Some(&attribution.win_reason))
                .into_iter()
                .map(|c| CardRef {
                    id: c.id.clone(),
                    text: c.text.clone(),
                })
                .collect(),
        ),
        None => (vec![], vec![]),
    };
    let profiles: HashMap<i64, RecentProfile> = HashMap::new();
    let prompt = build_user_prompt(
        &attribution,
        &PromptMaterial {
            snapshot: &analysis.snapshot,
            timeline: analysis.timeline.as_ref(),
            profiles: &profiles,
        },
        mode,
        me,
        &[],
    );
    Prepared {
        queue_id: game.queue_id,
        attribution,
        prompt,
        card_ids,
        cards,
        s1_ms,
    }
}

/// 评测模型（同 TS `resolveEvalModel`）：`--model` 覆盖；否则按生产规则读远程配置的 `models`
/// （`matchCritique` → `default` → 内置兜底），读不到用兜底
pub fn resolve_eval_model(cli: Option<&str>, config: &Path) -> String {
    if let Some(m) = cli.map(str::trim).filter(|m| !m.is_empty()) {
        return m.to_string();
    }
    let remote: Option<ModelOverrides> = std::fs::read_to_string(config)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| {
            v.get("models").and_then(Value::as_object).map(|o| {
                o.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
        });
    pick_model(
        AiProvider::DashScope,
        MATCH_CRITIQUE_SCENE,
        &ModelOverrides::new(),
        remote.as_ref(),
        MATCH_CRITIQUE_FALLBACK,
        MATCH_CRITIQUE_SCENE_ONLY,
    )
    .model
}

/// 命令行 → 配置；默认同 TS：变体 S、2 轮、上限 1000 局、无 tag
pub fn config_from_args(cli: &CliArgs) -> Result<RunConfig, String> {
    let variants: Vec<String> = cli
        .get("variants")
        .unwrap_or("S")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .fold(Vec::<String>::new(), |mut acc, v| {
            // 去重保序：重复变体会让同一结果文件被准备两次
            if !acc.contains(&v) {
                acc.push(v);
            }
            acc
        });
    if variants.is_empty() || variants.iter().any(|v| !VARIANTS.contains(&v.as_str())) {
        return Err("--variants 只能是 S、S0（逗号分隔）".to_string());
    }
    let runs = cli.usize_or("runs", 2)?;
    if runs == 0 || runs > u32::MAX as usize {
        return Err("--runs 至少为 1".to_string());
    }
    let tag = cli.get("tag").unwrap_or("").to_string();
    if !tag.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("--tag 只能是英文字母与数字（汇总排序口径，见计划决定 7）".to_string());
    }
    Ok(RunConfig {
        fixtures: cli.path_or("fixtures", DEFAULT_FIXTURES_DIR),
        results: cli.path_or("results", DEFAULT_RESULTS_DIR),
        variants,
        runs: runs as u32,
        limit: cli.usize_or("limit", 1000)?,
        tag,
        model: resolve_eval_model(cli.get("model"), Path::new(AI_CONFIG_PATH)),
        fresh: cli.flag("fresh"),
        concurrency: CONCURRENCY,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct JobKey {
    /// 变体 + tag（即结果文件名）
    variant: String,
    game_id: i64,
    mode: &'static str,
    run: u32,
}

struct Job {
    key: JobKey,
    /// 局序号（index.json 中的位置，从 1 起），只用于进度输出
    ordinal: usize,
    prepared: Arc<Prepared>,
}

fn review_mode(mode: &str) -> ReviewMode {
    if mode == "player" {
        ReviewMode::Player
    } else {
        ReviewMode::Overview
    }
}

/// 临时文件 + rename（Windows 上 `std::fs::rename` 覆盖已存在的目标）
fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("jsonl.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("写临时结果文件失败：{e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("替换结果文件失败：{e}"))
}

/// 已完成任务的 `(gameId, mode, run)`
type DoneKey = (i64, &'static str, u32);

/// 续跑前置检查：结果文件里已有其他模型的成功行则拒绝（`--fresh` 不检查）。
/// 信息里只带模型名；调用方应在任何改写文件之前调用
pub fn check_resume_models(cfg: &RunConfig) -> Result<(), String> {
    if cfg.fresh {
        return Ok(());
    }
    for v in &cfg.variants {
        let path = results_file(&cfg.results, &format!("{v}{}", cfg.tag));
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let other = text
            .split('\n')
            .filter_map(|l| serde_json::from_str::<ResultRow>(l).ok())
            .filter(|r| r.ok)
            .find_map(|r| r.model.filter(|m| *m != cfg.model));
        if let Some(m) = other {
            return Err(format!(
                "结果文件已有其他模型（{m}）的结果，请换 --tag 或加 --fresh"
            ));
        }
    }
    Ok(())
}

/// 续跑准备：`fresh` 清空；否则只留成功行（失败行 / 坏行删掉以便重跑）。
/// 返回已完成的 `(gameId, mode, run)` 与删掉的行数
fn prepare_results_file(path: &Path, fresh: bool) -> Result<(Vec<DoneKey>, usize), String> {
    if fresh || !path.exists() {
        std::fs::write(path, "").map_err(|e| format!("建结果文件失败：{e}"))?;
        return Ok((vec![], 0));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("读结果文件失败：{e}"))?;
    let (mut kept, mut keys, mut dropped) = (String::new(), Vec::new(), 0);
    // 末行缺换行（Ctrl-C 截断）时也重写，免得下一次追加粘到末行上
    let needs_rewrite = !text.is_empty() && !text.ends_with('\n');
    for line in text.split('\n').filter(|l| !l.is_empty()) {
        let parsed = serde_json::from_str::<ResultRow>(line)
            .ok()
            .filter(|r| r.ok);
        let key = parsed.and_then(|r| {
            let mode = MODES.into_iter().find(|m| *m == r.mode)?;
            Some((r.game_id, mode, u32::try_from(r.run).ok()?))
        });
        match key {
            Some(k) => {
                keys.push(k);
                kept.push_str(line);
                kept.push('\n');
            }
            None => dropped += 1,
        }
    }
    if dropped > 0 || needs_rewrite {
        write_atomic(path, &kept)?;
    }
    Ok((keys, dropped))
}

fn load_game(corpus: &Corpus, game_id: i64) -> Option<(LcuGame, Option<SlimTimeline>)> {
    let gf = corpus.game(game_id).ok()?;
    let game: LcuGame = serde_json::from_value(gf.game).ok()?;
    let slim = corpus.slim(game_id).ok()?;
    Some((game, slim))
}

/// 跑一批：规划（续跑跳过 / 重开局 / 缺时间线）→ 串行备好提示词 → 并发调模型 → 每条结果立即追加一行
pub async fn run_eval(
    cfg: &RunConfig,
    model: &dyn EvalModel,
    log: &(dyn Fn(String) + Sync),
) -> Result<RunStats, String> {
    check_resume_models(cfg)?;
    let corpus = Corpus::new(&cfg.fixtures);
    let index = corpus.index()?;
    let names = corpus.names()?;
    std::fs::create_dir_all(&cfg.results).map_err(|e| format!("建结果目录失败：{e}"))?;
    let mut stats = RunStats::default();

    let mut done: HashSet<JobKey> = HashSet::new();
    for v in &cfg.variants {
        let file = format!("{v}{}", cfg.tag);
        let (keys, dropped) = prepare_results_file(&results_file(&cfg.results, &file), cfg.fresh)?;
        stats.dropped_lines += dropped;
        done.extend(keys.into_iter().map(|(game_id, mode, run)| JobKey {
            variant: file.clone(),
            game_id,
            mode,
            run,
        }));
    }

    let games: Vec<Option<(LcuGame, Option<SlimTimeline>)>> = index
        .iter()
        .take(cfg.limit)
        .map(|e| load_game(&corpus, e.game_id))
        .collect();
    let mut cache: HashMap<(bool, i64, &'static str), Arc<Prepared>> = HashMap::new();
    let mut jobs: Vec<Job> = Vec::new();
    for v in &cfg.variants {
        let file = format!("{v}{}", cfg.tag);
        let wants_timeline = v == "S";
        for (i, (entry, loaded)) in index.iter().zip(&games).enumerate() {
            for run in 1..=cfg.runs {
                for mode in MODES {
                    stats.planned += 1;
                    let key = JobKey {
                        variant: file.clone(),
                        game_id: entry.game_id,
                        mode,
                        run,
                    };
                    if done.contains(&key) {
                        stats.done_before += 1;
                        continue;
                    }
                    let Some((game, slim)) = loaded else {
                        stats.bad_games += 1;
                        continue;
                    };
                    // 生产：重开局不调模型
                    if game.game_duration < REMAKE_MAX_SECONDS {
                        stats.remakes += 1;
                        continue;
                    }
                    // 生产：只有召唤师峡谷 / 嚎哭深渊拉时间线
                    let slim_for_job = if wants_timeline && matches!(game.map_id, 11 | 12) {
                        match slim {
                            Some(s) => Some(s),
                            None => {
                                stats.no_timeline += 1;
                                continue;
                            }
                        }
                    } else {
                        None
                    };
                    let prepared = cache
                        .entry((slim_for_job.is_some(), entry.game_id, mode))
                        .or_insert_with(|| {
                            Arc::new(prepare(game, slim_for_job, &names, review_mode(mode)))
                        })
                        .clone();
                    jobs.push(Job {
                        key,
                        ordinal: i + 1,
                        prepared,
                    });
                }
            }
        }
    }

    let mut writers: HashMap<String, Mutex<std::fs::File>> = HashMap::new();
    for v in &cfg.variants {
        let file = format!("{v}{}", cfg.tag);
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(results_file(&cfg.results, &file))
            .map_err(|e| format!("打开结果文件 {file}.jsonl 失败：{e}"))?;
        writers.insert(file, Mutex::new(f));
    }
    let total = jobs.len();
    let finished = AtomicUsize::new(0);
    let ok = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);
    let write_error: Mutex<Option<String>> = Mutex::new(None);
    futures::stream::iter(jobs)
        .for_each_concurrent(cfg.concurrency, |job| {
            let (writers, finished, ok, failed, write_error) =
                (&writers, &finished, &ok, &failed, &write_error);
            async move {
                // 结果文件写失败后不再调模型（避免白花钱）
                if write_error.lock().expect("错误槽").is_some() {
                    return;
                }
                let p = &job.prepared;
                let t0 = Instant::now();
                let result = model
                    .call(&cfg.model, STAGE2_SYSTEM_PROMPT, &p.prompt)
                    .await;
                let s2_ms = t0.elapsed().as_millis() as u64;
                let (is_ok, output, error) = match result {
                    Ok(t) => (true, t, None),
                    Err(e) => (false, String::new(), Some(e)),
                };
                let row = RunRow {
                    variant: job.key.variant.clone(),
                    game_id: job.key.game_id,
                    queue_id: p.queue_id,
                    run: job.key.run,
                    card_ids: p.card_ids.clone(),
                    mode: job.key.mode.to_string(),
                    model: cfg.model.clone(),
                    ok: is_ok,
                    error,
                    s1_ms: p.s1_ms,
                    s1_retried: false,
                    s2_ms,
                    prompt_chars: u16_len(&p.prompt),
                    attribution: p.attribution.clone(),
                    prompt: p.prompt.clone(),
                    output,
                    cards: p.cards.clone(),
                };
                let line = format!(
                    "{}\n",
                    serde_json::to_string(&row).expect("结果行总能序列化")
                );
                if let Some(w) = writers.get(&job.key.variant) {
                    let mut f = w.lock().expect("结果文件锁");
                    if let Err(e) = f.write_all(line.as_bytes()).and_then(|_| f.flush()) {
                        let mut slot = write_error.lock().expect("错误槽");
                        if slot.is_none() {
                            *slot = Some(format!("写结果文件失败：{e}"));
                        }
                    }
                }
                if is_ok {
                    ok.fetch_add(1, Ordering::SeqCst);
                } else {
                    failed.fetch_add(1, Ordering::SeqCst);
                }
                let n = finished.fetch_add(1, Ordering::SeqCst) + 1;
                log(format!(
                    "[{n}/{total}] {} #{} {} r{} {}",
                    job.key.variant,
                    job.ordinal,
                    job.key.mode,
                    job.key.run,
                    if is_ok { "ok" } else { "失败" }
                ));
            }
        })
        .await;
    if let Some(e) = write_error.into_inner().expect("错误槽") {
        return Err(e);
    }
    stats.ok = ok.into_inner();
    stats.failed = failed.into_inner();
    Ok(stats)
}

/// 收尾一行（只有计数）
pub fn stats_line(s: &RunStats) -> String {
    format!(
        "完成：计划 {}，已完成跳过 {}，成功 {}，失败 {}；跳过重开局 {}、缺时间线 {}、坏对局文件 {}；续跑移除旧失败 / 坏行 {}",
        s.planned, s.done_before, s.ok, s.failed, s.remakes, s.no_timeline, s.bad_games, s.dropped_lines
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicUsize;

    use futures::FutureExt;
    use rank_analysis_lib::ai_review::eval::corpus::import_corpus;
    use rank_analysis_lib::ai_review::prompt::profile::ProfileRequest;
    use rank_analysis_lib::ai_review::{
        run_review, AnalyzeRequest, ReviewBackend, ReviewEvent, ReviewModeArg, TimelineStatus,
    };
    use rank_analysis_lib::command::ai::{AiError, CancelSignal, ChatTarget, Provider};

    // examples/ai_eval_run/ 往上三级是 rank-analysis-app/
    const REG_A: &str = include_str!(
        "../../../src/services/ai/shared/scoring/__tests__/fixtures/regression-a.json"
    );
    const REG_B: &str = include_str!(
        "../../../src/services/ai/shared/scoring/__tests__/fixtures/regression-b.json"
    );

    fn champion_names() -> HashMap<i64, String> {
        (1..=999).map(|i| (i, format!("测试英雄{i}"))).collect()
    }

    /// 临时语料：导入回归局 A（gameId 1）/ B（gameId 2）；返回 (fixtures, results)
    /// 测试结束时删掉临时根目录
    struct TempRoot(PathBuf);
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn corpus(tag: &str) -> (PathBuf, PathBuf, TempRoot) {
        let root = std::env::temp_dir().join(format!("aie-run-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("1.json"), REG_A).unwrap();
        std::fs::write(src.join("2.json"), REG_B).unwrap();
        let champs: Vec<Value> = champion_names()
            .into_iter()
            .map(|(v, l)| serde_json::json!({ "value": v, "label": l }))
            .collect();
        std::fs::write(src.join("champions.json"), Value::Array(champs).to_string()).unwrap();
        let fixtures = root.join("fixtures");
        let s = import_corpus(&src, &Corpus::new(&fixtures)).unwrap();
        assert_eq!(s.imported, 2);
        (fixtures, root.join("results"), TempRoot(root))
    }

    fn cfg(fixtures: &Path, results: &Path, variants: &[&str], runs: u32) -> RunConfig {
        RunConfig {
            fixtures: fixtures.to_path_buf(),
            results: results.to_path_buf(),
            variants: variants.iter().map(|s| s.to_string()).collect(),
            runs,
            limit: 1000,
            tag: String::new(),
            model: "test-model".into(),
            fresh: false,
            concurrency: CONCURRENCY,
        }
    }

    /// 假模型：可设失败与延迟；统计调用数与最大并发
    #[derive(Default)]
    struct FakeModel {
        fail: bool,
        delay_ms: u64,
        calls: AtomicUsize,
        in_flight: AtomicUsize,
        max_in_flight: AtomicUsize,
    }

    impl EvalModel for FakeModel {
        fn call<'a>(
            &'a self,
            _model: &'a str,
            _system: &'a str,
            user: &'a str,
        ) -> BoxFuture<'a, Result<String, String>> {
            async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_in_flight.fetch_max(now, Ordering::SeqCst);
                if self.delay_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(self.delay_ms)).await;
                }
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
                if self.fail {
                    Err("HTTP 500".to_string())
                } else {
                    Ok(format!("## 一句话定论\n输出 {}", u16_len(user)))
                }
            }
            .boxed()
        }
    }

    fn rows(results: &Path, variant: &str) -> Vec<Value> {
        std::fs::read_to_string(results_file(results, variant))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn quiet(_: String) {}

    /// 驱动生产 `run_review` 的探针后端：记下发给模型的提示词
    struct ProdProbe {
        slim: Option<SlimTimeline>,
        names: HashMap<i64, String>,
        user: Mutex<Option<String>>,
    }

    impl ReviewBackend for ProdProbe {
        fn timeline<'a>(
            &'a self,
            _game: &'a LcuGame,
        ) -> BoxFuture<'a, (Option<SlimTimeline>, TimelineStatus)> {
            let s = self.slim.clone();
            let st = if s.is_some() {
                TimelineStatus::Ok
            } else {
                TimelineStatus::Unavailable
            };
            async move { (s, st) }.boxed()
        }
        fn champion_names(&self) -> HashMap<i64, String> {
            self.names.clone()
        }
        fn profiles<'a>(
            &'a self,
            _requests: &'a [ProfileRequest],
        ) -> BoxFuture<'a, HashMap<String, Option<RecentProfile>>> {
            async { HashMap::new() }.boxed()
        }
        fn note_briefs<'a>(&'a self) -> BoxFuture<'a, Option<HashMap<String, String>>> {
            async { None }.boxed()
        }
        fn resolve_model<'a>(
            &'a self,
            _scene: &'a str,
            _fallback: &'a str,
            _scene_only: bool,
        ) -> BoxFuture<'a, String> {
            async { "m".to_string() }.boxed()
        }
        fn resolve_target<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Option<ChatTarget>> {
            async move {
                Some(ChatTarget {
                    provider: Provider::DashScope,
                    model: model.to_string(),
                    api_key: None,
                    base_url: None,
                })
            }
            .boxed()
        }
        fn stream<'a>(
            &'a self,
            _target: &'a ChatTarget,
            _system: &'a str,
            user: &'a str,
            _cancel: &'a CancelSignal,
            _on_chunk: &'a mut (dyn FnMut(&str) + Send),
        ) -> BoxFuture<'a, Result<String, AiError>> {
            *self.user.lock().unwrap() = Some(user.to_string());
            async { Ok(String::new()) }.boxed()
        }
        fn abort_stream(&self, _request_id: &str) {}
        fn cache_read(&self, _key: &str) -> Option<String> {
            None
        }
        fn cache_write(&self, _key: &str, _markdown: &str) {}
    }

    /// `prepare` 与生产 `run_review` 逐字一致（提示词、归因、模型可见卡片的 id 与文本）
    async fn assert_matches_production(game_v: &Value, slim: Option<&SlimTimeline>) {
        let game: LcuGame = serde_json::from_value(game_v.clone()).unwrap();
        let names = champion_names();
        let table = NameTable::new(names.clone());
        // 本人 participantId：与 prepare 同一算法
        let input = from_lcu(&game, slim, &table, game.queried_puuid());
        let me = analyze_with_data(&input, AI_REVIEW_FIXES, &DEFAULT_SCORING_DATA)
            .snapshot
            .players
            .iter()
            .find(|p| p.is_me)
            .map(|p| p.participant_id);
        assert!(me.is_some());
        for (mode, arg) in [
            (ReviewMode::Overview, ReviewModeArg::Overview),
            (ReviewMode::Player, ReviewModeArg::Player),
        ] {
            let p = prepare(&game, slim, &table, mode);
            let probe = ProdProbe {
                slim: slim.cloned(),
                names: names.clone(),
                user: Mutex::new(None),
            };
            let req = AnalyzeRequest {
                game: game_v.clone(),
                mode: Some(arg),
                // 前端整局模式不传 participantId；单人模式传本人
                participant_id: if mode == ReviewMode::Player { me } else { None },
                request_id: "t".into(),
            };
            let mut events: Vec<ReviewEvent> = Vec::new();
            run_review(
                &req,
                &probe,
                &CancelSignal::never(),
                &mut |e: ReviewEvent| {
                    events.push(e);
                    true
                },
            )
            .await;
            assert_eq!(
                probe.user.lock().unwrap().as_deref(),
                Some(p.prompt.as_str()),
                "{mode:?} 提示词与生产不一致"
            );
            let att = events
                .iter()
                .find_map(|e| match e {
                    ReviewEvent::Attribution { attribution } => Some(attribution.clone()),
                    _ => None,
                })
                .unwrap();
            assert_eq!(att, p.attribution);
            let shown: Vec<(String, String)> = events
                .iter()
                .find_map(|e| match e {
                    ReviewEvent::Cards { cards, .. } => Some(
                        cards
                            .clone()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|c| (c.id, c.text))
                            .collect(),
                    ),
                    _ => None,
                })
                .unwrap();
            let mine: Vec<(String, String)> = p
                .cards
                .iter()
                .map(|c| (c.id.clone(), c.text.clone()))
                .collect();
            assert_eq!(shown, mine, "{mode:?} 卡片与生产不一致");
            if slim.is_some() {
                assert!(!p.cards.is_empty() && !p.card_ids.is_empty());
            } else {
                assert!(p.cards.is_empty() && p.card_ids.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn prepare_matches_production_run_review() {
        let v: Value = serde_json::from_str(REG_A).unwrap();
        let slim: SlimTimeline = serde_json::from_value(v["slim"].clone()).unwrap();
        assert_matches_production(&v["game"], Some(&slim)).await;
    }

    #[tokio::test]
    async fn prepare_matches_production_without_timeline() {
        let v: Value = serde_json::from_str(REG_A).unwrap();
        assert_matches_production(&v["game"], None).await;
    }

    #[tokio::test]
    async fn resume_refuses_other_model_and_leaves_file_untouched() {
        let (fx, rs, _guard) = corpus("model");
        run_eval(&cfg(&fx, &rs, &["S0"], 1), &FakeModel::default(), &quiet)
            .await
            .unwrap();
        let path = results_file(&rs, "S0");
        let before = std::fs::read(&path).unwrap();
        let mut other = cfg(&fx, &rs, &["S0"], 1);
        other.model = "other-model".into();
        let m = FakeModel::default();
        let err = run_eval(&other, &m, &quiet).await.unwrap_err();
        assert!(
            err.contains("test-model") && err.contains("--fresh"),
            "{err}"
        );
        assert_eq!(m.calls.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // 同模型正常续跑（已全部完成，不调模型）
        let s = run_eval(&cfg(&fx, &rs, &["S0"], 1), &m, &quiet)
            .await
            .unwrap();
        assert_eq!((s.done_before, s.ok), (4, 0));
        // --fresh 允许换模型
        other.fresh = true;
        let s = run_eval(&other, &m, &quiet).await.unwrap();
        assert_eq!(s.ok, 4);
    }

    #[tokio::test]
    async fn resume_repairs_missing_trailing_newline() {
        let (fx, rs, _guard) = corpus("nl");
        run_eval(&cfg(&fx, &rs, &["S0"], 1), &FakeModel::default(), &quiet)
            .await
            .unwrap();
        let path = results_file(&rs, "S0");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.trim_end_matches('\n')).unwrap();
        let s = run_eval(&cfg(&fx, &rs, &["S0"], 2), &FakeModel::default(), &quiet)
            .await
            .unwrap();
        assert_eq!((s.done_before, s.ok), (4, 4));
        // 每行都是完整 JSON（rows 逐行解析）：新行没有粘到旧末行上
        assert_eq!(rows(&rs, "S0").len(), 8);
    }

    #[test]
    fn variants_are_deduplicated_in_order() {
        let c = config_from_args(&cli(&["--variants", "S0,S,S0,S"])).unwrap();
        assert_eq!(c.variants, vec!["S0".to_string(), "S".to_string()]);
    }

    #[tokio::test]
    async fn run_writes_rows_with_ts_fields() {
        let (fx, rs, _guard) = corpus("fields");
        let model = FakeModel::default();
        let mut c = cfg(&fx, &rs, &["S"], 1);
        c.tag = "t1".into();
        let s = run_eval(&c, &model, &quiet).await.unwrap();
        assert_eq!((s.planned, s.ok, s.failed), (4, 4, 0));
        let rs_rows = rows(&rs, "St1");
        assert_eq!(rs_rows.len(), 4);
        let want: BTreeSet<&str> = [
            "variant",
            "gameId",
            "queueId",
            "run",
            "cardIds",
            "mode",
            "model",
            "ok",
            "s1Ms",
            "s1Retried",
            "s2Ms",
            "promptChars",
            "attribution",
            "prompt",
            "output",
            "cards",
        ]
        .into_iter()
        .collect();
        for r in &rs_rows {
            let keys: BTreeSet<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(keys, want);
            assert_eq!(r["variant"], "St1");
            assert_eq!(r["model"], "test-model");
            assert_eq!(r["s1Retried"], false);
            assert_eq!(r["queueId"], 420);
            assert_eq!(
                r["promptChars"].as_u64().unwrap() as usize,
                u16_len(r["prompt"].as_str().unwrap())
            );
            let ids: Vec<&str> = r["cardIds"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap())
                .collect();
            assert!(!ids.is_empty());
            assert!(r["cards"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| ids.contains(&c["id"].as_str().unwrap())));
        }
        let modes: BTreeSet<&str> = rs_rows
            .iter()
            .map(|r| r["mode"].as_str().unwrap())
            .collect();
        assert_eq!(modes, ["overview", "player"].into_iter().collect());
    }

    #[tokio::test]
    async fn failures_are_recorded_then_retried_on_resume() {
        let (fx, rs, _guard) = corpus("retry");
        let bad = FakeModel {
            fail: true,
            ..Default::default()
        };
        let s1 = run_eval(&cfg(&fx, &rs, &["S0"], 1), &bad, &quiet)
            .await
            .unwrap();
        assert_eq!((s1.ok, s1.failed), (0, 4));
        assert!(rows(&rs, "S0")
            .iter()
            .all(|r| r["ok"] == false && r["error"] == "HTTP 500" && r["output"] == ""));
        // 模拟 Ctrl-C 截断的半行
        {
            let mut f = OpenOptions::new()
                .append(true)
                .open(results_file(&rs, "S0"))
                .unwrap();
            f.write_all(b"{\"variant\":").unwrap();
        }
        let good = FakeModel::default();
        let s2 = run_eval(&cfg(&fx, &rs, &["S0"], 1), &good, &quiet)
            .await
            .unwrap();
        assert_eq!(
            (s2.dropped_lines, s2.done_before, s2.ok, s2.failed),
            (5, 0, 4, 0)
        );
        assert_eq!(good.calls.load(Ordering::SeqCst), 4);
        assert!(rows(&rs, "S0").iter().all(|r| r["ok"] == true));
        // 全部完成后再跑：不调模型
        let again = FakeModel::default();
        let s3 = run_eval(&cfg(&fx, &rs, &["S0"], 1), &again, &quiet)
            .await
            .unwrap();
        assert_eq!((s3.planned, s3.done_before, s3.ok), (4, 4, 0));
        assert_eq!(again.calls.load(Ordering::SeqCst), 0);
        assert_eq!(rows(&rs, "S0").len(), 4);
        // --fresh：清空重跑
        let fresh = FakeModel::default();
        let mut c = cfg(&fx, &rs, &["S0"], 1);
        c.fresh = true;
        let s4 = run_eval(&c, &fresh, &quiet).await.unwrap();
        assert_eq!((s4.done_before, s4.ok), (0, 4));
        assert_eq!(rows(&rs, "S0").len(), 4);
    }

    #[tokio::test]
    async fn s_variant_skips_games_without_timeline() {
        let (fx, rs, _guard) = corpus("notl");
        std::fs::remove_file(fx.join("slim").join("2.json")).unwrap();
        let s = run_eval(
            &cfg(&fx, &rs, &["S", "S0"], 1),
            &FakeModel::default(),
            &quiet,
        )
        .await
        .unwrap();
        assert_eq!((s.planned, s.no_timeline, s.ok), (8, 2, 6));
        assert!(rows(&rs, "S").iter().all(|r| r["gameId"] == 1));
        assert_eq!(rows(&rs, "S0").len(), 4);
    }

    #[tokio::test]
    async fn remakes_are_skipped() {
        let (fx, rs, _guard) = corpus("remake");
        let p = fx.join("games").join("1.json");
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        v["game"]["gameDuration"] = serde_json::json!(200);
        std::fs::write(&p, v.to_string()).unwrap();
        let s = run_eval(&cfg(&fx, &rs, &["S0"], 1), &FakeModel::default(), &quiet)
            .await
            .unwrap();
        assert_eq!((s.remakes, s.ok), (2, 2));
    }

    #[tokio::test]
    async fn concurrency_is_capped_at_three() {
        let (fx, rs, _guard) = corpus("conc");
        let m = FakeModel {
            delay_ms: 40,
            ..Default::default()
        };
        // 2 局 × 3 轮 × 2 模式 = 12 次调用；提示词在并发段之前备好，模型调用同时起步
        let s = run_eval(&cfg(&fx, &rs, &["S0"], 3), &m, &quiet)
            .await
            .unwrap();
        assert_eq!(s.ok, 12);
        assert_eq!(m.max_in_flight.load(Ordering::SeqCst), 3);
    }

    fn cli(xs: &[&str]) -> CliArgs {
        let v: Vec<String> = xs.iter().map(|s| s.to_string()).collect();
        CliArgs::parse(&v, VALUE_KEYS, FLAG_KEYS).unwrap()
    }

    #[test]
    fn config_validates_variants_and_tag() {
        assert!(config_from_args(&cli(&["--variants", "V9"])).is_err());
        assert!(config_from_args(&cli(&["--tag", "a-b"])).is_err());
        assert!(config_from_args(&cli(&["--runs", "0"])).is_err());
        let c = config_from_args(&cli(&[
            "--variants",
            "S,S0",
            "--runs",
            "1",
            "--limit",
            "3",
            "--tag",
            "b2",
            "--model",
            "qwen-flash",
            "--fresh",
        ]))
        .unwrap();
        assert_eq!(c.variants, vec!["S".to_string(), "S0".to_string()]);
        assert_eq!((c.runs, c.limit, c.tag.as_str()), (1, 3, "b2"));
        assert_eq!(c.model, "qwen-flash");
        assert!(c.fresh);
        assert_eq!(c.concurrency, 3);
        let d = config_from_args(&cli(&[])).unwrap();
        assert_eq!(d.variants, vec!["S".to_string()]);
        assert_eq!((d.runs, d.limit, d.fresh), (2, 1000, false));
        assert_eq!(d.fixtures, PathBuf::from(DEFAULT_FIXTURES_DIR));
        assert_eq!(d.results, PathBuf::from(DEFAULT_RESULTS_DIR));
    }

    #[test]
    fn resolve_eval_model_follows_production_rule() {
        let dir = std::env::temp_dir().join(format!("aie-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = TempRoot(dir.clone());
        let p = dir.join("ai-config.json");
        std::fs::write(&p, r#"{"models":{"matchCritique":"a","default":"b"}}"#).unwrap();
        assert_eq!(resolve_eval_model(None, &p), "a");
        assert_eq!(resolve_eval_model(Some("x"), &p), "x");
        std::fs::write(&p, r#"{"models":{"default":"b"}}"#).unwrap();
        assert_eq!(resolve_eval_model(None, &p), "b");
        assert_eq!(
            resolve_eval_model(None, &dir.join("nope.json")),
            MATCH_CRITIQUE_FALLBACK
        );
    }
}
