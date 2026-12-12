//! # 对局搜索对拍（3c-2）
//!
//! 输入由 [`synthetic_inputs`] 构造（`examples/ai_search_parity -- --emit-inputs` 写出），原 TS 生成器
//! `scripts/parity/aiSearchGolden.eval.ts` 走生产入口 `parseMatchQuery` 出黄金；TS 解析已删除（3c-2 Task 8），生成器随之删除，
//! 黄金冻结为回归基线。比对没有登记表、没有容差：提示词逐字节，查询条件严格 JSON，错误文本逐字。只有合成数据。

use std::collections::BTreeSet;
use std::sync::Mutex;

use futures::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::prompt::{ChampionEntry, ModeEntry};
use super::{normalize_query_text, parse_match_query_with, QueryCache, SearchBackend};
use crate::ai_review::parity::{first_json_diff, first_text_diff};
use crate::command::ai::{AiError, ChatTarget, Provider};

/// 黄金格式版本（与生成器 `VERSION` 同步）
pub const GOLDEN_VERSION: u64 = 1;
/// 黄金类别
pub const GOLDEN_KIND: &str = "ai-search";
/// 两边的 `resolveModel` 假实现都返回它，请求必须用它
pub const PARITY_MODEL: &str = "model-under-test";
const SYSTEM_HEAD: &str = "你是英雄联盟战绩检索条件解析器。";
const SYSTEM_TAIL: &str = "所有数字必须来自清单,禁止编造。";
const USER_HEAD: &str = "今天是 ";
const USER_TAIL: &str = "请输出 JSON 检索条件。";

/// 合成的模型输出
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ModelOutput {
    Ok { content: String },
    Err { error: String },
}

/// 一份合成输入（TS 生成器按同名字段 mock）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SearchCase {
    /// 已标准化的文本（比较器校验）
    pub text: String,
    pub today: String,
    pub champions: Vec<ChampionEntry>,
    pub modes: Vec<ModeEntry>,
    pub output: ModelOutput,
}

/// 一份带名字的合成输入
pub struct SyntheticInput {
    pub name: &'static str,
    pub case: SearchCase,
}

impl SyntheticInput {
    /// 写给 TS 生成器的 `<name>.input.json`
    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "input": self.case })
    }
}

/// 用 [`SearchCase`] 回答全部 IO 的后端；记录模型参数与请求
pub struct FixtureBackend {
    case: SearchCase,
    /// (scene, fallback, sceneOnly)
    pub model_calls: Mutex<Vec<(String, String, bool)>>,
    /// (system, user, json)
    pub requests: Mutex<Vec<(String, String, bool)>>,
}

impl FixtureBackend {
    pub fn new(case: SearchCase) -> Self {
        FixtureBackend {
            case,
            model_calls: Mutex::new(vec![]),
            requests: Mutex::new(vec![]),
        }
    }
}

impl SearchBackend for FixtureBackend {
    fn today(&self) -> String {
        self.case.today.clone()
    }
    fn champions(&self) -> Vec<ChampionEntry> {
        self.case.champions.clone()
    }
    fn modes(&self) -> Vec<ModeEntry> {
        self.case.modes.clone()
    }
    fn resolve_model<'a>(
        &'a self,
        scene: &'a str,
        fallback: &'a str,
        scene_only: bool,
    ) -> BoxFuture<'a, String> {
        self.model_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((scene.to_string(), fallback.to_string(), scene_only));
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
    fn complete<'a>(
        &'a self,
        target: &'a ChatTarget,
        system: &'a str,
        user: &'a str,
        json: bool,
    ) -> BoxFuture<'a, Result<String, AiError>> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((system.to_string(), user.to_string(), json));
        let out = if target.model != PARITY_MODEL {
            Err(AiError::Failed("请求没用场景解析出的模型".into()))
        } else {
            match &self.case.output {
                ModelOutput::Ok { content } => Ok(content.clone()),
                ModelOutput::Err { error } => Err(AiError::Failed(error.clone())),
            }
        };
        Box::pin(async move { out })
    }
}

// ── 合成数据（英雄名是公开游戏数据；玩家名虚构）──

fn champ(value: i64, label: &str, nickname: &str, real_name: &str) -> ChampionEntry {
    ChampionEntry {
        value,
        label: label.into(),
        nickname: nickname.into(),
        real_name: real_name.into(),
    }
}

fn champions() -> Vec<ChampionEntry> {
    vec![
        champ(51, "皮城女警", "女警 (Caitlyn)", "凯特琳"),
        champ(222, "暴走萝莉", "金克丝 (Jinx)", "金克丝"),
        champ(64, "盲僧", "瞎子 (LeeSin)", "李青"),
        champ(36, "祖安狂人", "蒙多 (DrMundo)", "蒙多医生"),
        champ(157, "疾风剑豪", "亚索 (Yasuo)", "亚索"),
    ]
}

fn modes() -> Vec<ModeEntry> {
    [
        ("全部", 0),
        ("单双排位", 420),
        ("灵活组排", 440),
        ("极地大乱斗", 450),
        ("匹配", 430),
    ]
    .into_iter()
    .map(|(label, value)| ModeEntry {
        label: label.into(),
        value,
    })
    .collect()
}

fn case(text: &str, today: &str, output: ModelOutput) -> SearchCase {
    SearchCase {
        text: text.into(),
        today: today.into(),
        champions: champions(),
        modes: modes(),
        output,
    }
}

fn ok(v: Value) -> ModelOutput {
    ModelOutput::Ok {
        content: v.to_string(),
    }
}

fn raw(s: &str) -> ModelOutput {
    ModelOutput::Ok { content: s.into() }
}

/// 全部合成输入（名字唯一；改这里必须重跑 TS 生成器——但 TS 删除后黄金冻结，见计划决定 17 同理）
pub fn synthetic_inputs() -> Vec<SyntheticInput> {
    let t = "2026-09-01";
    let mk = |name: &'static str, case: SearchCase| SyntheticInput { name, case };
    vec![
        mk("s-happy", case("这个月我用女警队友金克丝赢的", t, ok(json!({
            "timeRange": { "from": "2026-08-02", "to": null }, "selfChampionIds": [51],
            "allyChampionIds": [222], "result": "win", "intent": "list" })))),
        mk("s-fenced-junk", case("上周对面有蒙多我输了的排位", t, raw(
            "好的,结果如下:\n```json\n{\"enemyChampionIds\":[36,9999,\"64\",36,51.0],\"queueIds\":[420,440,9999,0],\"result\":\"loss\",\"timeRange\":{\"from\":\"2026-08-25\"}}\n```\n请查收"))),
        mk("s-future-to", case("我用亚索的那几把", t, ok(json!({
            "timeRange": { "from": "2020-01-01", "to": "2999-12-31" }, "selfChampionIds": [157] })))),
        mk("s-future-from", case("明年的对局", t, ok(json!({
            "timeRange": { "from": "2999-01-01", "to": "2999-12-31" } })))),
        mk("s-position-noword", case("上周我玩亚索的大乱斗", t, ok(json!({
            "selfChampionIds": [157], "selfPositions": ["MIDDLE"], "queueIds": [450] })))),
        mk("s-position-word", case("我打野赢的那把", t, ok(json!({
            "selfPositions": ["JUNGLE", "MID", 42, "JUNGLE", "UTILITY"], "result": "win" })))),
        mk("s-ad-word", case("我玩ad输的", t, ok(json!({ "selfPositions": ["BOTTOM"], "result": "loss" })))),
        mk("s-iso-datetime", case("八月的对局", t, ok(json!({
            "timeRange": { "from": "2026-08-01T00:00:00Z", "to": " 2026-08-31T15:30:00.000Z" } })))),
        mk("s-odd-dates", case("二月底的对局", t, ok(json!({
            "timeRange": { "from": "2026-02-30", "to": "2026-08-31" } })))),
        mk("s-inverted-names", case("跟老熟人碰见过几次", t, ok(json!({
            "timeRange": { "from": "2026-08-31", "to": "2026-08-01" },
            "playerNames": [" 某人#123 ", "某人#123", "", 42, null, "老熟人"],
            "intent": "count_encounters", "result": "DRAW" })))),
        mk("s-not-json", case("随便说说", t, raw("抱歉我做不到"))),
        mk("s-ai-error", case("网络坏了", t, ModelOutput::Err { error: "网络错误".into() })),
        mk("s-empty", case("空回复", t, raw(""))),
        mk("s-array-root", case("数组", t, raw("[1,2]"))),
        mk("s-null", case("空值", t, raw("null"))),
        mk("s-month-end", case("8月我用金克丝赢的", "2026-03-31", ok(json!({
            "timeRange": { "from": "2025-08-01", "to": "2025-08-31" }, "selfChampionIds": [222] })))),
        mk("s-bad-month", case("八月到现在", t, ok(json!({
            "timeRange": { "from": "2026-08-01", "to": "2026-13-01" } })))),
        mk("s-timerange-array", case("怪形状", t, ok(json!({
            "timeRange": ["2026-08-01"], "queueIds": "420", "myTeamChampionIds": [64, 64, 36] })))),
    ]
}

// ── 比较器 ──

fn field<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a Value, String> {
    v.get(key).ok_or_else(|| format!("{what}.{key} 缺失"))
}

fn req_nonempty<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a str, String> {
    let s = field(v, key, what)?
        .as_str()
        .ok_or_else(|| format!("{what}.{key} 不是字符串"))?;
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

fn parse<T: DeserializeOwned>(v: &Value, what: &str) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| format!("{what} 解析失败（{:?}）", e.classify()))
}

/// 比一份黄金：结构残缺返回 `Err`；内容差异返回非空列表（空 = 一致）
///
/// 用 `futures::executor::block_on` 跑编排（`FixtureBackend` 全是立即就绪的 future），不要在 tokio 运行时里调用。
pub fn check_golden(g: &Value) -> Result<Vec<String>, String> {
    if g.get("version").and_then(Value::as_u64) != Some(GOLDEN_VERSION) {
        return Err("version 不符".into());
    }
    if g.get("kind").and_then(Value::as_str) != Some(GOLDEN_KIND) {
        return Err("kind 不符".into());
    }
    req_nonempty(g, "name", "golden")?;
    let case: SearchCase = parse(field(g, "input", "golden")?, "input")?;
    if normalize_query_text(&case.text) != case.text {
        return Err("input.text 不是标准化文本".into());
    }
    let exp = field(g, "expected", "golden")?;
    let call = field(exp, "modelCall", "expected")?;
    let scene = req_nonempty(call, "scene", "expected.modelCall")?;
    let fallback = req_nonempty(call, "fallback", "expected.modelCall")?;
    let scene_only = req_bool(call, "sceneOnly", "expected.modelCall")?;
    let request = field(exp, "request", "expected")?;
    let system = req_nonempty(request, "system", "expected.request")?;
    let user = req_nonempty(request, "user", "expected.request")?;
    let json_mode = req_bool(request, "jsonMode", "expected.request")?;
    if !system.starts_with(SYSTEM_HEAD) || !system.ends_with(SYSTEM_TAIL) {
        return Err("expected.request.system 不完整".into());
    }
    if !user.starts_with(USER_HEAD) || !user.ends_with(USER_TAIL) {
        return Err("expected.request.user 不完整".into());
    }
    let outcome = field(exp, "outcome", "expected")?;
    let (want_query, want_error) = match (outcome.get("query"), outcome.get("error")) {
        (Some(q), None) if q.is_object() => (Some(q), None),
        (None, Some(e)) => (
            None,
            Some(
                e.as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("expected.outcome.error 不是非空字符串")?,
            ),
        ),
        _ => return Err("expected.outcome 须恰有 query（对象）或 error 之一".into()),
    };

    let backend = FixtureBackend::new(case.clone());
    let got = futures::executor::block_on(parse_match_query_with(
        &case.text,
        &backend,
        &QueryCache::default(),
    ));

    let mut diffs = vec![];
    let calls = backend
        .model_calls
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if calls != vec![(scene.to_string(), fallback.to_string(), scene_only)] {
        diffs.push(format!(
            "modelCall：黄金 ({scene}, {fallback}, {scene_only})，Rust {calls:?}"
        ));
    }
    let requests = backend
        .requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match requests.as_slice() {
        [(sys, usr, json)] => {
            if let Some(d) = first_text_diff(system, sys) {
                diffs.push(format!("system {d}"));
            }
            if let Some(d) = first_text_diff(user, usr) {
                diffs.push(format!("user {d}"));
            }
            if *json != json_mode {
                diffs.push(format!("jsonMode：黄金 {json_mode}，Rust {json}"));
            }
        }
        _ => diffs.push(format!("请求 {} 次", requests.len())),
    }
    match (&got, want_query, want_error) {
        (Ok(q), Some(wq), None) => {
            let actual = serde_json::to_value(q).map_err(|e| e.to_string())?;
            if let Some(d) = first_json_diff("outcome.query", wq, &actual) {
                diffs.push(d);
            }
        }
        (Err(e), None, Some(we)) => {
            if e != we {
                diffs.push("outcome.error 文本不同".into());
            }
        }
        _ => diffs.push(format!(
            "outcome 类型不同（Rust {}）",
            if got.is_ok() { "query" } else { "error" }
        )),
    }
    Ok(diffs)
}

/// 黄金集合必须与合成输入完全一致（名字一一对应、输入逐字段相同）；测试与 CLI 共用
///
/// # 参数
/// - `found`: 每份黄金的 `(name, input)`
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
    use super::super::schema::empty_query;
    use super::super::{PARSE_NOT_JSON, PARSE_REQUEST_FAILED};
    use super::*;
    use std::collections::HashSet;

    const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ai-search");

    fn load(name: &str) -> Value {
        let text = std::fs::read_to_string(format!("{DIR}/{name}.golden.json"))
            .unwrap_or_else(|e| panic!("读 {name} 失败：{e}"));
        serde_json::from_str(&text).unwrap()
    }

    fn all_goldens() -> Vec<(String, Value)> {
        let mut files: Vec<_> = std::fs::read_dir(DIR)
            .expect("黄金目录")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with(".golden.json"))
            .collect();
        files.sort();
        files
            .iter()
            .map(|p| {
                let name = p
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .trim_end_matches(".golden.json")
                    .to_string();
                let g = load(&name);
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
    fn synthetic_inputs_round_trip_unique_and_normalized() {
        let inputs = synthetic_inputs();
        let names: HashSet<&str> = inputs.iter().map(|i| i.name).collect();
        assert_eq!(names.len(), inputs.len());
        assert_eq!(inputs.len(), 18);
        for inp in &inputs {
            let v = serde_json::to_value(&inp.case).unwrap();
            let back: SearchCase = serde_json::from_value(v).unwrap();
            assert_eq!(back, inp.case, "{}", inp.name);
            assert_eq!(
                normalize_query_text(&inp.case.text),
                inp.case.text,
                "{}",
                inp.name
            );
        }
    }

    #[test]
    fn committed_goldens_match_rust() {
        let all = all_goldens();
        assert_eq!(all.len(), 18, "黄金份数");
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
    fn committed_goldens_cover_the_case_matrix() {
        let all = all_goldens();
        let errors: HashSet<String> = all
            .iter()
            .filter_map(|(_, g)| {
                g["expected"]["outcome"]["error"]
                    .as_str()
                    .map(str::to_string)
            })
            .collect();
        for e in [PARSE_NOT_JSON, PARSE_REQUEST_FAILED, "网络错误"] {
            assert!(errors.contains(e), "黄金没覆盖错误：{e}");
        }
        let users: Vec<&str> = all
            .iter()
            .map(|(_, g)| g["expected"]["request"]["user"].as_str().unwrap())
            .collect();
        assert!(users.iter().any(|u| u.contains(
            "(如「2月」)才用该月边界 → {\"from\":\"2026-02-01\",\"to\":\"2026-02-28\"}"
        )));
        assert!(
            users.iter().all(|u| !u.contains("\n0|全部")),
            "value=0 的队列不进清单"
        );
        let queries: Vec<&Value> = all
            .iter()
            .filter_map(|(_, g)| g["expected"]["outcome"].get("query"))
            .collect();
        let any = |f: &dyn Fn(&Value) -> bool| queries.iter().any(|q| f(q));
        assert!(any(&|q| q["intent"] == "count_encounters"
            && q["playerNames"] == json!(["某人#123", "老熟人"])));
        // 非法月份：to 降级为 null，合法的 from 保留
        assert!(any(
            &|q| q["timeRange"] == json!({ "from": "2026-08-01", "to": null })
        ));
        // 真实日历校验（R2）：2026-02-30 不存在 → from 为 null，合法的 to 保留
        assert!(any(
            &|q| q["timeRange"] == json!({ "from": null, "to": "2026-08-31" })
        ));
        assert!(any(&|q| q["selfPositions"] == json!(["JUNGLE", "UTILITY"])));
        assert!(any(&|q| q["selfPositions"] == json!(["BOTTOM"])));
        assert!(any(
            &|q| q["enemyChampionIds"] == json!([36, 51]) && q["queueIds"] == json!([420, 440])
        ));
        assert!(any(
            &|q| q["timeRange"] == json!({ "from": "2020-01-01", "to": null })
        ));
        assert!(any(&|q| *q == serde_json::to_value(empty_query()).unwrap()));
    }

    #[test]
    fn golden_rejects_hollow_or_partial() {
        let base = load("s-happy");
        assert!(check_golden(&base).unwrap().is_empty());
        for key in ["modelCall", "request", "outcome"] {
            let mut g = base.clone();
            g["expected"].as_object_mut().unwrap().remove(key);
            assert_rejected(&g, key);
        }
        for key in ["system", "user", "jsonMode"] {
            let mut g = base.clone();
            g["expected"]["request"]
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert_rejected(&g, key);
        }
        let mut g = base.clone();
        let u = g["expected"]["request"]["user"]
            .as_str()
            .unwrap()
            .to_string();
        let cut: String = u.chars().take(u.chars().count() - 5).collect();
        g["expected"]["request"]["user"] = json!(cut);
        assert_rejected(&g, "user 截断");
        let mut g = base.clone();
        g["expected"]["request"]["user"] = json!(u.replacen("皮城女警", "皮城女将", 1));
        assert_rejected(&g, "user 中间改一处");
        let mut g = base.clone();
        g["expected"]["modelCall"]["scene"] = json!("tagSuggest");
        assert_rejected(&g, "scene 改动");
        let mut g = base.clone();
        g["expected"]["request"]["jsonMode"] = json!(false);
        assert_rejected(&g, "jsonMode 改动");
        let mut g = base.clone();
        g["expected"]["outcome"]["query"]["selfChampionIds"] = json!([52]);
        assert_rejected(&g, "query 改动");
        let mut g = base.clone();
        g["expected"]["outcome"]["query"] = json!({});
        assert_rejected(&g, "query 空壳");
        let mut g = base.clone();
        g["expected"]["outcome"]["error"] = json!("x");
        assert_rejected(&g, "query 与 error 并存");
        let mut g = load("s-ai-error");
        g["expected"]["outcome"]["error"] = json!("别的错误");
        assert_rejected(&g, "error 文本改动");
        let mut g = base.clone();
        g["input"]["text"] = json!(" 这个月我用女警队友金克丝赢的");
        assert_rejected(&g, "未标准化文本");
        let mut g = base.clone();
        g["version"] = json!(2);
        assert_rejected(&g, "version");
        let mut g = base.clone();
        g["kind"] = json!("ai-tags");
        assert_rejected(&g, "kind");
        let mut g = base.clone();
        g["name"] = json!("");
        assert_rejected(&g, "name 空");
    }

    #[test]
    fn input_set_check_rejects_missing_extra_and_changed() {
        let full: Vec<(String, Value)> = synthetic_inputs()
            .iter()
            .map(|i| (i.name.to_string(), serde_json::to_value(&i.case).unwrap()))
            .collect();
        assert!(check_input_set(&full).is_ok());
        assert!(check_input_set(&full[1..]).is_err(), "缺一份");
        let mut extra = full.clone();
        extra.push(("s-extra".into(), full[0].1.clone()));
        assert!(check_input_set(&extra).is_err(), "多一份");
        let mut dup = full.clone();
        dup.push(full[0].clone());
        assert!(check_input_set(&dup).is_err(), "重复");
        let mut changed = full.clone();
        changed[0].1["today"] = json!("2026-09-02");
        assert!(check_input_set(&changed).is_err(), "输入被改");
    }

    #[test]
    fn golden_name_must_match_file_stem() {
        let all = all_goldens();
        let (name, g) = &all[0];
        assert!(check_golden_name(name, g).is_ok());
        assert!(check_golden_name("s-happy-renamed", g).is_err(), "改名冒充");
        let mut hollow = g.clone();
        hollow.as_object_mut().unwrap().remove("name");
        assert!(check_golden_name(name, &hollow).is_err(), "缺 name");
    }
}
