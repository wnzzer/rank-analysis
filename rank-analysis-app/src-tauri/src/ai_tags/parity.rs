//! # 标签建议对拍（3c-2）
//!
//! 输入由 [`synthetic_inputs`] 构造（`examples/ai_tags_parity -- --emit-inputs` 写出），原 TS 生成器
//! `scripts/parity/aiTagsGolden.eval.ts` 走生产入口 `requestTagSuggestions` 出黄金（另出 `vocab.golden.json`）；
//! TS 编排已删除（3c-2 Task 9），生成器随之删除，黄金冻结为回归基线。比对没有登记表、没有容差：
//! 两阶段提示词逐字节、模型参数逐字段、结果严格 JSON
//! （只去掉随机的 `id`；`generatedAt` 由夹具钉死）、反重复与缓存状态逐项。只有合成数据。

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use futures::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::prompt::STAGE1_SYSTEM_PROMPT;
use super::vocab::{sample_vocab, BAD_VOCAB, GOOD_VOCAB};
use super::{run_suggest, SuggestRequest, TagBackend, TagEvent, TagStores};
use crate::ai_review::parity::{first_json_diff, first_text_diff};
use crate::ai_search::prompt::ModeEntry;
use crate::command::ai::{AiError, CancelSignal, ChatTarget, Provider};

/// 黄金格式版本（与生成器 `VERSION` 同步）
pub const GOLDEN_VERSION: u64 = 1;
/// 黄金类别
pub const GOLDEN_KIND: &str = "ai-tags";
/// 词库黄金类别
pub const VOCAB_KIND: &str = "ai-tags-vocab";
/// 词库黄金文件名
pub const VOCAB_GOLDEN: &str = "vocab.golden.json";
/// 词库黄金的抽样组数
pub const VOCAB_SAMPLES: usize = 6;
/// 两边的 `resolveModel` 假实现都返回它
pub const PARITY_MODEL: &str = "model-under-test";
/// 夹具的 `generatedAt`
pub const FIXTURE_NOW: &str = "2026-12-11T00:00:00.000Z";
const STAGE1_HEAD: &str = "你是 LOL 数据分析师。";
const STAGE1_TAIL: &str = "- 不要写任何标签命名（这一步只产候选信号）";
const STAGE2_HEAD: &str = "你是 LOL 锐评命名师。";
const STAGE2_TAIL: &str = "- 输出只放 JSON，不要外裹 markdown 代码块";
const USER1_HEAD: &str = "赢局 (N=";
const USER2_HEAD: &str = "{\"goodCandidates\":";

/// 合成的一阶段输出
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StageOutput {
    /// 阶段 1 用拼接后的整体；阶段 2 逐块推
    Ok {
        chunks: Vec<String>,
    },
    Err {
        error: String,
    },
}

/// 一份合成输入
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TagCase {
    pub puuid: String,
    pub games: Vec<Value>,
    pub modes: Vec<ModeEntry>,
    pub good_seed: u32,
    pub bad_seed: u32,
    /// 运行前已有的反重复批次
    pub recent: Vec<Vec<String>>,
    /// 阶段 1 每次请求依次返回
    pub stage1: Vec<StageOutput>,
    pub stage2: Option<StageOutput>,
}

pub struct SyntheticInput {
    pub name: &'static str,
    pub case: TagCase,
}

impl SyntheticInput {
    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "input": self.case })
    }
}

type Calls = Mutex<Vec<(String, String, bool)>>;

/// 用 [`TagCase`] 回答全部 IO 的后端
pub struct FixtureBackend {
    case: TagCase,
    stage1: Mutex<VecDeque<StageOutput>>,
    pub model_calls: Calls,
    pub stage1_calls: Calls,
    pub stage2_calls: Calls,
    next_id: AtomicUsize,
}

impl FixtureBackend {
    pub fn new(case: TagCase) -> Self {
        FixtureBackend {
            stage1: Mutex::new(case.stage1.iter().cloned().collect()),
            case,
            model_calls: Mutex::new(vec![]),
            stage1_calls: Mutex::new(vec![]),
            stage2_calls: Mutex::new(vec![]),
            next_id: AtomicUsize::new(0),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl TagBackend for FixtureBackend {
    fn my_puuid<'a>(&'a self) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move { Ok(self.case.puuid.clone()) })
    }
    fn recent_games<'a>(&'a self, _puuid: &'a str) -> BoxFuture<'a, Result<Vec<Value>, String>> {
        Box::pin(async move { Ok(self.case.games.clone()) })
    }
    fn queue_modes(&self) -> Vec<ModeEntry> {
        self.case.modes.clone()
    }
    fn vocab_seeds(&self) -> (u32, u32) {
        (self.case.good_seed, self.case.bad_seed)
    }
    fn resolve_model<'a>(
        &'a self,
        scene: &'a str,
        fallback: &'a str,
        scene_only: bool,
    ) -> BoxFuture<'a, String> {
        lock(&self.model_calls).push((scene.to_string(), fallback.to_string(), scene_only));
        Box::pin(async { PARITY_MODEL.to_string() })
    }
    fn resolve_target<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Option<ChatTarget>> {
        Box::pin(async move {
            Some(ChatTarget {
                provider: Provider::DashScope,
                model: model.to_string(),
                api_key: None,
                base_url: None,
            })
        })
    }
    fn stream<'a>(
        &'a self,
        target: &'a ChatTarget,
        system: &'a str,
        user: &'a str,
        json: bool,
        _cancel: &'a CancelSignal,
        on_chunk: &'a mut (dyn FnMut(&str) + Send),
    ) -> BoxFuture<'a, Result<String, AiError>> {
        Box::pin(async move {
            if target.model != PARITY_MODEL {
                return Err(AiError::Failed("请求没用场景解析出的模型".into()));
            }
            let stage1 = system == STAGE1_SYSTEM_PROMPT;
            lock(if stage1 {
                &self.stage1_calls
            } else {
                &self.stage2_calls
            })
            .push((system.to_string(), user.to_string(), json));
            let out = if stage1 {
                lock(&self.stage1).pop_front()
            } else {
                self.case.stage2.clone()
            };
            match out {
                Some(StageOutput::Ok { chunks }) => {
                    if stage1 {
                        return Ok(chunks.concat());
                    }
                    for c in &chunks {
                        on_chunk(c);
                    }
                    Ok(chunks.concat())
                }
                Some(StageOutput::Err { error }) => Err(AiError::Failed(error)),
                None => Err(AiError::Failed("夹具输出不够用".into())),
            }
        })
    }
    fn abort_stream(&self, _request_id: &str) {}
    fn new_id(&self) -> String {
        format!(
            "fixture-{}",
            self.next_id.fetch_add(1, Ordering::Relaxed) + 1
        )
    }
    fn now_iso(&self) -> String {
        FIXTURE_NOW.to_string()
    }
}

// ── 合成数据（puuid 以 syn- 开头；英雄 id 是公开数据）──

const ME: &str = "syn-me";

/// 一名参与者
#[derive(Clone)]
struct P {
    puuid: &'static str,
    team: i64,
    champ: i64,
    pos: Option<&'static str>,
    spells: (i64, i64),
    lane: Option<&'static str>,
    win: bool,
    kda: (i64, i64, i64),
    dmg: i64,
    gold: i64,
    cs: (i64, i64),
    taken: i64,
    vision: Option<i64>,
    multi: (i64, i64, i64, i64),
}

fn p(puuid: &'static str, team: i64, champ: i64, win: bool, kda: (i64, i64, i64)) -> P {
    P {
        puuid,
        team,
        champ,
        pos: None,
        spells: (4, 14),
        lane: None,
        win,
        kda,
        dmg: 15_000,
        gold: 10_000,
        cs: (150, 10),
        taken: 18_000,
        vision: None,
        multi: (0, 0, 0, 0),
    }
}

fn participant(x: &P) -> Value {
    let mut stats = json!({ "win": x.win, "kills": x.kda.0, "deaths": x.kda.1, "assists": x.kda.2,
        "totalDamageDealtToChampions": x.dmg, "goldEarned": x.gold, "totalMinionsKilled": x.cs.0,
        "neutralMinionsKilled": x.cs.1, "totalDamageTaken": x.taken, "doubleKills": x.multi.0,
        "tripleKills": x.multi.1, "quadraKills": x.multi.2, "pentaKills": x.multi.3 });
    if let Some(v) = x.vision {
        stats["visionScore"] = json!(v);
    }
    let mut out = json!({ "championId": x.champ, "teamId": x.team, "spell1Id": x.spells.0, "spell2Id": x.spells.1, "stats": stats });
    if let Some(pos) = x.pos {
        out["teamPosition"] = json!(pos);
    }
    if let Some(lane) = x.lane {
        out["timeline"] = json!({ "lane": lane });
    }
    out
}

fn game(queue: i64, duration: i64, ps: &[P]) -> Value {
    json!({ "gameId": 1, "queueId": queue, "gameDuration": duration,
        "participants": ps.iter().map(participant).collect::<Vec<_>>(),
        "participantIdentities": ps.iter().map(|x| json!({ "player": { "puuid": x.puuid } })).collect::<Vec<_>>() })
}

/// 12 局变化丰富的本人对局 + 1 局没有本人（跳过）+ 1 局 0 时长
fn happy_games() -> Vec<Value> {
    let mut out = vec![];
    for i in 0..12i64 {
        let win = i % 3 != 2;
        // 第 4 种：64 不在任何职业表、虚弱 + 闪现 → 推断为 UNKNOWN
        let mut me = p(
            ME,
            100,
            [64, 157, 51, 64][(i % 4) as usize],
            win,
            (3 + i, 1 + i % 4, 5 + 2 * i),
        );
        me.dmg = 12_000 + 1_337 * i;
        me.gold = 9_000 + 611 * i;
        me.cs = (120 + 7 * i, 3 * i);
        me.taken = 15_000 + 999 * i;
        match i % 4 {
            0 => {
                me.pos = Some("JUNGLE");
                me.spells = (4, 11);
            }
            1 => {
                me.pos = Some("NONE");
                me.spells = (12, 4);
                me.lane = Some("MIDDLE");
            }
            2 => {
                me.spells = (7, 4);
                me.vision = Some(30 + i);
            }
            _ => {
                me.pos = Some("");
                me.spells = (3, 4);
            }
        }
        if i == 5 {
            me.multi = (2, 1, 0, 0);
        }
        if i == 7 {
            me.multi = (1, 1, 1, 1);
        }
        if i == 9 {
            me.multi = (3, 0, 1, 0);
        }
        let mut mate = p("syn-mate", 100, 86, win, (2 + i % 5, 2, 4));
        mate.dmg = 9_000 + 500 * i;
        mate.taken = 20_000;
        let foe = p("syn-foe", 200, 36, !win, (6, 3, 2));
        out.push(game(
            [420, 440, 450, 430][(i % 4) as usize],
            1_200 + 97 * i,
            &[me, mate, foe],
        ));
    }
    out.push(game(420, 1_500, &[p("syn-other", 100, 1, true, (1, 1, 1))]));
    out.push(game(450, 0, &[p(ME, 100, 99, false, (0, 0, 0))]));
    out
}

/// 6 局不同队列的单人对局（队列名走兜底）
fn queue_games() -> Vec<Value> {
    [430, 480, 490, 1700, 440, 420]
        .iter()
        .enumerate()
        .map(|(i, q)| {
            let mut me = p(ME, 100, 222, i % 2 == 0, (i as i64, 2, 3));
            me.pos = Some("BOTTOM");
            game(*q, 1_800, &[me])
        })
        .collect()
}

fn modes() -> Vec<ModeEntry> {
    [
        ("全部", 0),
        ("单双排位", 420),
        ("灵活组排", 440),
        ("极地大乱斗", 450),
    ]
    .into_iter()
    .map(|(label, value)| ModeEntry {
        label: label.into(),
        value,
    })
    .collect()
}

/// 阶段 1：围栏 + 闲话、乱序键、下标形键、重复键、`4.50` / `1e2` / 超大整数、Unicode 转义、控制字符、重复候选 id
const HAPPY_STAGE1: &str = r#"好的，下面是分析结果：
```json
{
  "styleSummary": "野区节奏型玩家，赢局 KDA 高",
  "modeBreakdown": [
    { "queueIds": [420, 440], "queueName": "单双排位", "winSignals": ["KDA 高"], "lossSignals": ["对线崩"], "sampleSize": 8 },
    { "queueIds": [450], "queueName": "极地大乱斗", "winSignals": [], "lossSignals": ["伤害低"], "sampleSize": 3 }
  ],
  "goodCandidates": [
    { "id": "g1", "metric": "kda", "queueIds": [420, 440], "direction": ">=", "threshold": 4.50, "countMin": 5, "evidence": "排位 KDA≥4.5 共 6 局", "vibe": ["输出型", "稳健"] },
    { "vibe": ["凶"], "evidence": "旧", "countMin": 4, "threshold": 1e2, "direction": ">", "queueIds": [], "metric": "dpm", "id": "g2", "evidence": "dpm 破百 \u001f 共 4 局", "10": "x", "2": "y" },
    { "id": "g3", "metric": "streak", "queueIds": [420], "direction": "win", "threshold": 0, "countMin": 3, "evidence": "三连胜", "vibe": [] },
    { "id": "g4", "metric": "killParticipation", "queueIds": [450], "direction": ">=", "threshold": 0.7, "countMin": 2.5, "evidence": "参团率高", "vibe": ["团战"], "extra": { "nested": [1, 2.0, "三"] } }
  ],
  "badCandidates": [
    { "id": "b1", "metric": "streak", "queueIds": [420, 440], "direction": "loss", "threshold": 0, "countMin": 3, "evidence": "近 3 场连败", "vibe": ["暮气"] },
    { "id": "b2", "metric": "deaths", "queueIds": [420, 440], "direction": ">=", "threshold": 8, "countMin": 3, "evidence": "死亡多", "vibe": ["翻车"] },
    { "id": "b3", "metric": "damageTakenShare", "queueIds": [], "direction": "<", "threshold": -0.5, "countMin": 1, "evidence": "承伤低", "vibe": [] },
    { "id": "b4", "metric": "wardScore", "queueIds": [450, 420], "direction": "!=", "threshold": 12345678901234567890, "countMin": 7, "evidence": "视野", "vibe": ["盲"] },
    { "id": "b1", "metric": "kda", "queueIds": [420], "direction": "<=", "threshold": 1, "countMin": 5, "evidence": "重复 id：后者覆盖", "vibe": [] }
  ]
}
```
以上。"#;

/// 阶段 2：三块，含去空白、禁用词、过短 / 过长名、空描述、空 id、对不上候选的 id、同 id 多次命名
fn happy_stage2() -> Vec<String> {
    vec![
        r#"{"good":[{"id":"g1","name":" 雕花匠 ","desc":" 排位 KDA≥4.5 至少 5 局 "},{"id":"g2","name":"夜枭","desc":"每分钟伤害破百 至少 4 局"},{"id":"g4","name":"团战发动机","desc":"大乱斗参团率高 至少 2.5 局"},"#.to_string(),
        r#"{"id":"g3","name":"排位送葬人","desc":"x"},{"id":"g3","name":"王","desc":"x"},{"id":"g9","name":"不存在的","desc":"候选里没有"},{"id":"g3","name":"三连胜者","desc":"排位三连胜"}],"#.to_string(),
        r#""bad":[{"id":"b1","name":"翻车王","desc":"排位低 KDA 至少 5 局"},{"id":"b2","name":"排位顶级独行侠王","desc":"x"},{"id":"b3","name":"咸鱼","desc":""},{"id":"b4","name":"盲人摸象","desc":"排位视野 至少 7 局"},{"id":"","name":"空号","desc":"x"},{"id":"b3","name":"承伤躲猫猫","desc":"承伤占比低 至少 1 局"}],"skipped":["g5",3]}"#.to_string(),
    ]
}

fn simple_cand(id: &str, metric: &str, direction: &str, threshold: f64, count_min: f64) -> Value {
    json!({ "id": id, "metric": metric, "queueIds": [420, 440], "direction": direction, "threshold": threshold,
            "countMin": count_min, "evidence": "合成证据", "vibe": ["稳"] })
}

fn minimal_stage1() -> String {
    json!({
        "styleSummary": "合成风格摘要",
        "modeBreakdown": [],
        "goodCandidates": [simple_cand("g1", "kda", ">=", 3.0, 5.0), simple_cand("g2", "damage", ">=", 20000.0, 5.0),
                           simple_cand("g3", "csm", ">", 7.0, 4.0), simple_cand("g4", "gpm", ">=", 400.0, 5.0)],
        "badCandidates": [simple_cand("b1", "streak", "loss", 0.0, 3.0), simple_cand("b2", "deaths", ">=", 8.0, 5.0),
                          simple_cand("b3", "kda", "<=", 1.0, 5.0), simple_cand("b4", "streak", "loss", 0.0, 4.0)]
    })
    .to_string()
}

fn minimal_stage2() -> Vec<String> {
    let s = json!({
        "good": [{ "id": "g1", "name": "雕花匠", "desc": "排位 KDA 高 至少 5 局" }, { "id": "g3", "name": "补刀机器", "desc": "排位每分钟补刀多 至少 4 局" }],
        "bad": [{ "id": "b1", "name": "暮气", "desc": "排位近 3 场连败" }],
        "skipped": []
    })
    .to_string();
    let at = s.find("\"good\"").unwrap_or(1);
    vec![s[..at].to_string(), s[at..].to_string()]
}

fn ok(chunks: Vec<String>) -> StageOutput {
    StageOutput::Ok { chunks }
}

fn one(s: &str) -> StageOutput {
    StageOutput::Ok {
        chunks: vec![s.to_string()],
    }
}

fn err(s: &str) -> StageOutput {
    StageOutput::Err {
        error: s.to_string(),
    }
}

fn names(batches: &[&[&str]]) -> Vec<Vec<String>> {
    batches
        .iter()
        .map(|b| b.iter().map(|s| s.to_string()).collect())
        .collect()
}

fn base_case(games: Vec<Value>, stage1: Vec<StageOutput>, stage2: Option<StageOutput>) -> TagCase {
    TagCase {
        puuid: ME.into(),
        games,
        modes: modes(),
        good_seed: 1,
        bad_seed: 2,
        recent: vec![],
        stage1,
        stage2,
    }
}

/// 全部合成输入
pub fn synthetic_inputs() -> Vec<SyntheticInput> {
    let mk = |name: &'static str, case: TagCase| SyntheticInput { name, case };
    let insufficient_games: Vec<Value> = (0..4)
        .map(|i| game(420, 1_600, &[p(ME, 100, 64, i % 2 == 0, (i, 1, 2))]))
        .chain((0..2).map(|_| game(420, 1_600, &[p("syn-other", 100, 64, true, (1, 1, 1))])))
        .collect();
    vec![
        mk(
            "t-happy",
            TagCase {
                good_seed: 12_345,
                bad_seed: 67_890,
                recent: names(&[&["雕花匠"], &["夜枭", "屠夫"]]),
                ..base_case(
                    happy_games(),
                    vec![one(HAPPY_STAGE1)],
                    Some(ok(happy_stage2())),
                )
            },
        ),
        mk(
            "t-insufficient",
            base_case(insufficient_games, vec![], None),
        ),
        mk(
            "t-stage1-retry",
            base_case(
                happy_games(),
                vec![one("not json"), one(&minimal_stage1())],
                Some(ok(minimal_stage2())),
            ),
        ),
        mk(
            "t-stage1-parse-fail",
            base_case(
                happy_games(),
                vec![one("hello"), one("```json\n{\"styleSummary\":1}\n```")],
                None,
            ),
        ),
        mk(
            "t-stage1-ai-error",
            base_case(happy_games(), vec![err("network down")], None),
        ),
        mk(
            "t-stage2-ai-error",
            base_case(
                happy_games(),
                vec![one(&minimal_stage1())],
                Some(err("stream died")),
            ),
        ),
        mk(
            "t-stage2-parse-fail",
            base_case(
                happy_games(),
                vec![one(&minimal_stage1())],
                Some(ok(vec![
                    "{\"good\":{}".to_string(),
                    ",\"bad\":[]}".to_string(),
                ])),
            ),
        ),
        mk(
            "t-full-recent",
            TagCase {
                modes: vec![],
                good_seed: 2_147_483_646,
                bad_seed: 0,
                recent: names(&[&["A1"], &["B1", "B2"], &["C1"]]),
                ..base_case(
                    queue_games(),
                    vec![one(&minimal_stage1())],
                    Some(ok(minimal_stage2())),
                )
            },
        ),
    ]
}

// ── 比较器 ──

fn field<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a Value, String> {
    v.get(key).ok_or_else(|| format!("{what}.{key} 缺失"))
}

fn req_str<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a str, String> {
    field(v, key, what)?
        .as_str()
        .ok_or_else(|| format!("{what}.{key} 不是字符串"))
}

fn req_nonempty<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a str, String> {
    let s = req_str(v, key, what)?;
    if s.is_empty() {
        return Err(format!("{what}.{key} 为空"));
    }
    Ok(s)
}

fn req_bool(v: &Value, key: &str, what: &str) -> Result<bool, String> {
    field(v, key, what)?
        .as_bool()
        .ok_or_else(|| format!("{what}.{key} 不是布尔"))
}

fn req_arr<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a Vec<Value>, String> {
    field(v, key, what)?
        .as_array()
        .ok_or_else(|| format!("{what}.{key} 不是数组"))
}

fn parse<T: DeserializeOwned>(v: &Value, what: &str) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| format!("{what} 解析失败（{:?}）", e.classify()))
}

/// 一次阶段调用 `{system, user, jsonMode}`；首尾防截断
fn call_of<'a>(
    v: &'a Value,
    what: &str,
    head: &str,
    tail: &str,
    user_head: &str,
) -> Result<(&'a str, &'a str, bool), String> {
    let system = req_nonempty(v, "system", what)?;
    let user = req_nonempty(v, "user", what)?;
    let json = req_bool(v, "jsonMode", what)?;
    if !system.starts_with(head) || !system.ends_with(tail) {
        return Err(format!("{what}.system 不完整"));
    }
    if !user.starts_with(user_head) {
        return Err(format!("{what}.user 不完整"));
    }
    Ok((system, user, json))
}

fn diff_call(
    diffs: &mut Vec<String>,
    what: &str,
    want: (&str, &str, bool),
    got: &(String, String, bool),
) {
    if let Some(d) = first_text_diff(want.0, &got.0) {
        diffs.push(format!("{what}.system {d}"));
    }
    if let Some(d) = first_text_diff(want.1, &got.1) {
        diffs.push(format!("{what}.user {d}"));
    }
    if want.2 != got.2 {
        diffs.push(format!("{what}.jsonMode 不同"));
    }
}

/// 比一份黄金：结构残缺返回 `Err`；内容差异返回非空列表（空 = 一致）。不要在 tokio 运行时里调用。
pub fn check_golden(g: &Value) -> Result<Vec<String>, String> {
    if g.get("version").and_then(Value::as_u64) != Some(GOLDEN_VERSION) {
        return Err("version 不符".into());
    }
    if g.get("kind").and_then(Value::as_str) != Some(GOLDEN_KIND) {
        return Err("kind 不符".into());
    }
    req_nonempty(g, "name", "golden")?;
    let case: TagCase = parse(field(g, "input", "golden")?, "input")?;
    let exp = field(g, "expected", "golden")?;
    let model_call = field(exp, "modelCall", "expected")?;
    let stage1_calls = req_arr(exp, "stage1Calls", "expected")?;
    let stage2_call = field(exp, "stage2Call", "expected")?;
    let outcome = field(exp, "outcome", "expected")?;
    let kind = req_nonempty(outcome, "kind", "expected.outcome")?;
    let recent_after = field(exp, "recentAfter", "expected")?;
    if !recent_after.is_array() {
        return Err("expected.recentAfter 不是数组".into());
    }
    let cached = req_bool(exp, "cached", "expected")?;

    let want_stage1: Vec<(&str, &str, bool)> = stage1_calls
        .iter()
        .enumerate()
        .map(|(i, c)| {
            call_of(
                c,
                &format!("expected.stage1Calls[{i}]"),
                STAGE1_HEAD,
                STAGE1_TAIL,
                USER1_HEAD,
            )
        })
        .collect::<Result<_, _>>()?;
    let want_stage2 = if stage2_call.is_null() {
        None
    } else {
        Some(call_of(
            stage2_call,
            "expected.stage2Call",
            STAGE2_HEAD,
            STAGE2_TAIL,
            USER2_HEAD,
        )?)
    };
    match kind {
        "ok" => {
            req_arr(outcome, "good", "expected.outcome")?;
            req_arr(outcome, "bad", "expected.outcome")?;
            field(outcome, "droppedCount", "expected.outcome")?
                .as_u64()
                .ok_or("expected.outcome.droppedCount 不是整数")?;
            if want_stage2.is_none() {
                return Err("ok 却没有 stage2Call".into());
            }
        }
        "insufficient" => {
            field(outcome, "gameCount", "expected.outcome")?
                .as_u64()
                .ok_or("expected.outcome.gameCount 不是整数")?;
            if !stage1_calls.is_empty() || !model_call.is_null() {
                return Err("insufficient 却调了模型".into());
            }
        }
        "aiError" => {
            req_nonempty(outcome, "error", "expected.outcome")?;
        }
        "parseError" => {}
        _ => return Err(format!("expected.outcome.kind 非法：{kind}")),
    }
    if kind != "insufficient" && (model_call.is_null() || stage1_calls.is_empty()) {
        return Err("缺 modelCall 或 stage1Calls".into());
    }

    // ── 跑 Rust ──
    let backend = FixtureBackend::new(case.clone());
    let stores = TagStores::default();
    for batch in &case.recent {
        stores.push_recent_names(&case.puuid, batch.clone());
    }
    let mut events: Vec<TagEvent> = vec![];
    let mut emit = |e: TagEvent| {
        events.push(e);
        true
    };
    let req = SuggestRequest {
        request_id: "parity".into(),
        force: false,
    };
    futures::executor::block_on(run_suggest(
        &req,
        &backend,
        &stores,
        &CancelSignal::never(),
        &mut emit,
    ));

    let mut diffs = vec![];
    let calls = lock(&backend.model_calls).clone();
    if model_call.is_null() {
        if !calls.is_empty() {
            diffs.push(format!("modelCall：黄金无，Rust {calls:?}"));
        }
    } else {
        let want = (
            req_nonempty(model_call, "scene", "expected.modelCall")?.to_string(),
            req_nonempty(model_call, "fallback", "expected.modelCall")?.to_string(),
            req_bool(model_call, "sceneOnly", "expected.modelCall")?,
        );
        if calls != vec![want.clone()] {
            diffs.push(format!("modelCall：黄金 {want:?}，Rust {calls:?}"));
        }
    }
    let s1 = lock(&backend.stage1_calls).clone();
    if s1.len() != want_stage1.len() {
        diffs.push(format!(
            "阶段 1 调用：黄金 {} 次，Rust {} 次",
            want_stage1.len(),
            s1.len()
        ));
    } else {
        for (i, (w, got)) in want_stage1.iter().zip(&s1).enumerate() {
            diff_call(&mut diffs, &format!("stage1Calls[{i}]"), *w, got);
        }
    }
    let s2 = lock(&backend.stage2_calls).clone();
    match (want_stage2, s2.as_slice()) {
        (None, []) => {}
        (Some(w), [got]) => diff_call(&mut diffs, "stage2Call", w, got),
        _ => diffs.push(format!("阶段 2 调用次数不同（Rust {}）", s2.len())),
    }

    // 事件序列：进入阶段 2 才有 stage1Done；stage2 片段与输入块逐一相同；最后恰好一个终止事件
    let mut want_kinds: Vec<&str> = vec![];
    if !s2.is_empty() {
        want_kinds.push("stage1Done");
        if let Some(StageOutput::Ok { chunks }) = &case.stage2 {
            want_kinds.extend(std::iter::repeat_n("stage2", chunks.len()));
        }
    }
    want_kinds.push(match kind {
        "ok" => "done",
        "insufficient" => "insufficient",
        _ => "error",
    });
    let got_kinds: Vec<&str> = events.iter().map(TagEvent::kind).collect();
    if got_kinds != want_kinds {
        diffs.push(format!("事件序列：期望 {want_kinds:?}，Rust {got_kinds:?}"));
    }
    if let Some(StageOutput::Ok { chunks }) = &case.stage2 {
        let texts: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                TagEvent::Stage2 { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if !texts.is_empty() && texts != chunks.iter().map(String::as_str).collect::<Vec<_>>() {
            diffs.push("stage2 片段与输入块不同".into());
        }
    }

    match (kind, events.last()) {
        (
            "ok",
            Some(TagEvent::Done {
                suggestions,
                cached: false,
            }),
        ) => {
            let ids: HashSet<&str> = suggestions
                .good
                .iter()
                .chain(&suggestions.bad)
                .map(|s| s.id.as_str())
                .collect();
            if ids.len() != suggestions.good.len() + suggestions.bad.len() || ids.contains("") {
                diffs.push("建议 id 为空或重复".into());
            }
            if suggestions.generated_at != FIXTURE_NOW {
                diffs.push("generatedAt 不是夹具时间".into());
            }
            for (key, list) in [("good", &suggestions.good), ("bad", &suggestions.bad)] {
                let mut actual = serde_json::to_value(list).map_err(|e| e.to_string())?;
                if let Some(arr) = actual.as_array_mut() {
                    for item in arr {
                        if let Some(o) = item.as_object_mut() {
                            o.remove("id");
                        }
                    }
                }
                if let Some(d) = first_json_diff(&format!("outcome.{key}"), &outcome[key], &actual)
                {
                    diffs.push(d);
                }
            }
            if outcome["droppedCount"].as_u64() != Some(suggestions.dropped_count as u64) {
                diffs.push("droppedCount 不同".into());
            }
        }
        ("insufficient", Some(TagEvent::Insufficient { game_count })) => {
            if outcome["gameCount"].as_u64() != Some(*game_count as u64) {
                diffs.push("gameCount 不同".into());
            }
        }
        (
            "aiError",
            Some(TagEvent::Error {
                message,
                parse_error: false,
            }),
        ) => {
            if outcome["error"].as_str() != Some(message.as_str()) {
                diffs.push("aiError 文本不同".into());
            }
        }
        (
            "parseError",
            Some(TagEvent::Error {
                parse_error: true, ..
            }),
        ) => {}
        _ => diffs.push(format!("终止事件与黄金 {kind} 不符")),
    }
    let recent =
        serde_json::to_value(stores.recent_batches(&case.puuid)).map_err(|e| e.to_string())?;
    if let Some(d) = first_json_diff("recentAfter", recent_after, &recent) {
        diffs.push(d);
    }
    if stores.cached(&case.puuid).is_some() != cached {
        diffs.push(format!("cached：黄金 {cached}"));
    }
    Ok(diffs)
}

fn vocab_json(v: &[(&str, &[&str])]) -> Value {
    Value::Array(v.iter().map(|(c, w)| json!([c, w])).collect())
}

/// 比词库黄金：词库逐项、6 组抽样逐词
pub fn check_vocab_golden(g: &Value) -> Result<Vec<String>, String> {
    if g.get("version").and_then(Value::as_u64) != Some(GOLDEN_VERSION) {
        return Err("version 不符".into());
    }
    if g.get("kind").and_then(Value::as_str) != Some(VOCAB_KIND) {
        return Err("kind 不符".into());
    }
    let good = field(g, "good", "vocab")?;
    let bad = field(g, "bad", "vocab")?;
    let samples = req_arr(g, "samples", "vocab")?;
    if samples.len() != VOCAB_SAMPLES {
        return Err(format!("samples 应为 {VOCAB_SAMPLES} 组"));
    }
    let mut diffs = vec![];
    if let Some(d) = first_json_diff("good", good, &vocab_json(GOOD_VOCAB)) {
        diffs.push(d);
    }
    if let Some(d) = first_json_diff("bad", bad, &vocab_json(BAD_VOCAB)) {
        diffs.push(d);
    }
    for (i, s) in samples.iter().enumerate() {
        let what = format!("samples[{i}]");
        let vocab = match req_str(s, "which", &what)? {
            "good" => GOOD_VOCAB,
            "bad" => BAD_VOCAB,
            other => return Err(format!("{what}.which 非法：{other}")),
        };
        let seed = field(s, "seed", &what)?
            .as_u64()
            .and_then(|x| u32::try_from(x).ok())
            .ok_or(format!("{what}.seed 非法"))?;
        let count = match field(s, "count", &what)? {
            Value::Null => None,
            v => Some(
                v.as_u64()
                    .and_then(|x| usize::try_from(x).ok())
                    .ok_or(format!("{what}.count 非法"))?,
            ),
        };
        let out = req_arr(s, "out", &what)?;
        if out.is_empty() {
            return Err(format!("{what}.out 为空"));
        }
        let rust = json!(sample_vocab(vocab, count, seed));
        if let Some(d) = first_json_diff(&format!("{what}.out"), &Value::Array(out.clone()), &rust)
        {
            diffs.push(d);
        }
    }
    Ok(diffs)
}

/// 黄金集合必须与合成输入完全一致（不含词库黄金）；测试与 CLI 共用
pub fn check_input_set(found: &[(String, Value)]) -> Result<(), String> {
    let inputs = synthetic_inputs();
    let want: BTreeSet<&str> = inputs.iter().map(|i| i.name).collect();
    let got: BTreeSet<&str> = found.iter().map(|(n, _)| n.as_str()).collect();
    if got.len() != found.len() {
        return Err("黄金名字重复".into());
    }
    if want != got {
        let missing: Vec<&&str> = want.difference(&got).collect();
        let extra: Vec<&&str> = got.difference(&want).collect();
        return Err(format!(
            "黄金集合与合成输入不符：缺 {missing:?}，多 {extra:?}"
        ));
    }
    for inp in &inputs {
        let Some((_, v)) = found.iter().find(|(n, _)| n == inp.name) else {
            return Err(format!("缺黄金 {}", inp.name));
        };
        let want_v = serde_json::to_value(&inp.case).map_err(|e| e.to_string())?;
        if let Some(d) = first_json_diff("input", &want_v, v) {
            return Err(format!(
                "{} 的输入与当前合成输入不一致（{d}）：改了合成数据就必须重跑生成器",
                inp.name
            ));
        }
    }
    Ok(())
}

/// 黄金文件名（去掉 `.golden.json` 的部分）必须与其 `name` 字段一致；测试与 CLI 共用
///
/// 防止把一份黄金改名冒充另一份：`check_input_set` 按 `name` 配对，文件名不一致会让两边对不上号。
pub fn check_golden_name(stem: &str, g: &Value) -> Result<(), String> {
    match g.get("name").and_then(Value::as_str) {
        Some(name) if name == stem => Ok(()),
        Some(name) => Err(format!("文件名 {stem} 与 name 字段 {name} 不一致")),
        None => Err(format!("{stem} 缺 name 字段")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ai-tags");

    fn load(file: &str) -> Value {
        let text = std::fs::read_to_string(format!("{DIR}/{file}"))
            .unwrap_or_else(|e| panic!("读 {file} 失败：{e}"));
        serde_json::from_str(&text).unwrap()
    }

    fn all_goldens() -> Vec<(String, Value)> {
        let mut files: Vec<String> = std::fs::read_dir(DIR)
            .expect("黄金目录")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|f| f.ends_with(".golden.json") && f != VOCAB_GOLDEN)
            .collect();
        files.sort();
        files
            .iter()
            .map(|f| {
                let name = f.trim_end_matches(".golden.json").to_string();
                let g = load(f);
                check_golden_name(&name, &g).unwrap();
                (name, g)
            })
            .collect()
    }

    fn assert_rejected(g: &Value, what: &str) {
        if let Ok(d) = check_golden(g) {
            assert!(!d.is_empty(), "{what} 应被拒收");
        }
    }

    #[test]
    fn synthetic_inputs_round_trip_and_unique() {
        let inputs = synthetic_inputs();
        assert_eq!(inputs.len(), 8);
        let names: HashSet<&str> = inputs.iter().map(|i| i.name).collect();
        assert_eq!(names.len(), inputs.len());
        for inp in &inputs {
            let back: TagCase =
                serde_json::from_value(serde_json::to_value(&inp.case).unwrap()).unwrap();
            assert_eq!(back, inp.case, "{}", inp.name);
            assert!(inp.case.puuid.starts_with("syn-"));
        }
    }

    #[test]
    fn committed_goldens_match_rust() {
        let all = all_goldens();
        assert_eq!(all.len(), 8, "黄金份数");
        for (name, g) in &all {
            let d = check_golden(g).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(d.is_empty(), "{name}: {d:?}");
        }
    }

    #[test]
    fn committed_goldens_match_input_set() {
        let found: Vec<(String, Value)> = all_goldens()
            .into_iter()
            .map(|(n, g)| (n, g["input"].clone()))
            .collect();
        check_input_set(&found).unwrap();
    }

    #[test]
    fn committed_vocab_golden_matches_rust() {
        let d = check_vocab_golden(&load(VOCAB_GOLDEN)).unwrap();
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn committed_goldens_cover_the_case_matrix() {
        let all = all_goldens();
        let kinds: HashSet<&str> = all
            .iter()
            .map(|(_, g)| g["expected"]["outcome"]["kind"].as_str().unwrap())
            .collect();
        for k in ["ok", "insufficient", "aiError", "parseError"] {
            assert!(kinds.contains(k), "黄金没覆盖终态 {k}");
        }
        let s1_users: Vec<&str> = all
            .iter()
            .flat_map(|(_, g)| {
                g["expected"]["stage1Calls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c["user"].as_str().unwrap())
            })
            .collect();
        for m in [
            "\"teamPosition\":\"UNKNOWN\"",
            "\"teamPosition\":\"JUNGLE\"",
            "\"lane\":\"MIDDLE\"",
            "\"queueName\":\"娱乐模式\"",
            "\"queueName\":\"匹配模式\"",
            "\"queueName\":\"单双排位\"",
            "\"multiKillsMax\":5",
            "\"dpm\":0",
        ] {
            assert!(
                s1_users.iter().any(|u| u.contains(m)),
                "阶段 1 用户提示词没覆盖：{m}"
            );
        }
        let s2: Vec<(&str, &str)> = all
            .iter()
            .filter_map(|(_, g)| {
                let c = &g["expected"]["stage2Call"];
                c["system"]
                    .as_str()
                    .map(|s| (s, c["user"].as_str().unwrap()))
            })
            .collect();
        assert!(s2
            .iter()
            .any(|(s, _)| s.contains("近期已用过：雕花匠、夜枭、屠夫\n")));
        assert!(s2.iter().any(|(s, _)| s.contains("近期已用过：(无)\n")));
        assert!(s2
            .iter()
            .any(|(s, _)| s.contains("【风格摘要】\n野区节奏型玩家，赢局 KDA 高\n")));
        for m in [
            r#"{"2":"y","10":"x","vibe":["凶"],"evidence":"dpm 破百 \u001f 共 4 局""#,
            r#""threshold":100"#,
            r#""threshold":4.5"#,
            "12345678901234567000",
            r#""extra":{"nested":[1,2,"三"]}"#,
        ] {
            assert!(
                s2.iter().any(|(_, u)| u.contains(m)),
                "阶段 2 用户提示词没覆盖：{m}"
            );
        }
        let happy = load("t-happy.golden.json");
        assert_eq!(happy["expected"]["outcome"]["droppedCount"], 1);
        assert_eq!(
            happy["expected"]["outcome"]["bad"][0]["condition"]["filters"][1]["metric"], "kda",
            "重复候选 id 后者覆盖"
        );
        let full = load("t-full-recent.golden.json");
        assert_eq!(full["expected"]["recentAfter"].as_array().unwrap().len(), 3);
        assert_eq!(
            full["expected"]["recentAfter"][0],
            json!(["B1", "B2"]),
            "最旧一批被挤掉"
        );
    }

    #[test]
    fn golden_rejects_hollow_or_partial() {
        let base = load("t-happy.golden.json");
        assert!(check_golden(&base).unwrap().is_empty());
        for key in [
            "modelCall",
            "stage1Calls",
            "stage2Call",
            "outcome",
            "recentAfter",
            "cached",
        ] {
            let mut g = base.clone();
            g["expected"].as_object_mut().unwrap().remove(key);
            assert_rejected(&g, key);
        }
        let mut g = base.clone();
        g["expected"]["stage1Calls"] = json!([]);
        assert_rejected(&g, "stage1Calls 空");
        let mut g = base.clone();
        let s = g["expected"]["stage2Call"]["system"]
            .as_str()
            .unwrap()
            .to_string();
        let cut: String = s.chars().take(s.chars().count() - 3).collect();
        g["expected"]["stage2Call"]["system"] = json!(cut);
        assert_rejected(&g, "stage2 system 截断");
        let mut g = base.clone();
        g["expected"]["stage2Call"]["system"] = json!(s.replacen("雕花匠", "雕花师", 1));
        assert_rejected(&g, "stage2 system 中间改一处");
        let mut g = base.clone();
        let u = g["expected"]["stage1Calls"][0]["user"]
            .as_str()
            .unwrap()
            .replacen("\"win\":true", "\"win\":false", 1);
        g["expected"]["stage1Calls"][0]["user"] = json!(u);
        assert_rejected(&g, "stage1 user 改动");
        let mut g = base.clone();
        g["expected"]["outcome"]["good"][0]["condition"]["filters"][1]["value"] = json!(4.6);
        assert_rejected(&g, "条件值改动");
        let mut g = base.clone();
        g["expected"]["outcome"]["good"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert_rejected(&g, "少一条建议");
        let mut g = base.clone();
        g["expected"]["outcome"]["good"][0]["id"] = json!("x");
        assert_rejected(&g, "多出 id 字段");
        let mut g = base.clone();
        g["expected"]["outcome"]["droppedCount"] = json!(0);
        assert_rejected(&g, "droppedCount 改动");
        let mut g = base.clone();
        g["expected"]["cached"] = json!(false);
        assert_rejected(&g, "cached 翻转");
        let mut g = base.clone();
        g["expected"]["recentAfter"] = json!([["雕花匠"]]);
        assert_rejected(&g, "recentAfter 改动");
        let mut g = base.clone();
        g["expected"]["outcome"]["kind"] = json!("parseError");
        assert_rejected(&g, "kind 改动");
        let mut g = base.clone();
        g["expected"]["modelCall"]["fallback"] = json!("qwen-max");
        assert_rejected(&g, "fallback 改动");
        let mut g = base.clone();
        g["version"] = json!(2);
        assert_rejected(&g, "version");
        let mut g = base.clone();
        g["name"] = json!("");
        assert_rejected(&g, "name 空");
        let mut g = load("t-stage1-ai-error.golden.json");
        g["expected"]["outcome"]["error"] = json!("别的");
        assert_rejected(&g, "aiError 文本改动");
    }

    #[test]
    fn vocab_golden_rejects_tampering() {
        let base = load(VOCAB_GOLDEN);
        let mut g = base.clone();
        g["good"][0][1][0] = json!("改过的词");
        assert!(!check_vocab_golden(&g).unwrap().is_empty());
        let mut g = base.clone();
        g["samples"][0]["out"][0] = json!("改过的词");
        assert!(!check_vocab_golden(&g).unwrap().is_empty());
        let mut g = base.clone();
        g["samples"].as_array_mut().unwrap().pop();
        assert!(check_vocab_golden(&g).is_err());
        let mut g = base.clone();
        g["samples"][1]["out"] = json!([]);
        assert!(check_vocab_golden(&g).is_err());
        let mut g = base;
        g["kind"] = json!("ai-tags");
        assert!(check_vocab_golden(&g).is_err());
    }

    #[test]
    fn input_set_check_rejects_missing_extra_and_changed() {
        let full: Vec<(String, Value)> = synthetic_inputs()
            .iter()
            .map(|i| (i.name.to_string(), serde_json::to_value(&i.case).unwrap()))
            .collect();
        assert!(check_input_set(&full).is_ok());
        assert!(check_input_set(&full[1..]).is_err());
        let mut extra = full.clone();
        extra.push(("t-extra".into(), full[0].1.clone()));
        assert!(check_input_set(&extra).is_err());
        let mut changed = full.clone();
        changed[0].1["goodSeed"] = json!(1);
        assert!(check_input_set(&changed).is_err());
    }

    #[test]
    fn golden_name_must_match_file_stem() {
        let all = all_goldens();
        let (name, g) = &all[0];
        assert!(check_golden_name(name, g).is_ok());
        assert!(check_golden_name("t-happy-renamed", g).is_err(), "改名冒充");
        let mut hollow = g.clone();
        hollow.as_object_mut().unwrap().remove("name");
        assert!(check_golden_name(name, &hollow).is_err(), "缺 name");
    }
}
