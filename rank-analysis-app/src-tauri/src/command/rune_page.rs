//! # 符文页写入
//!
//! 把推荐符文写成客户端的**临时符文页**：不占页位、不碰用户已有的任何符文页。
//!
//! ## 真机事实（2026-09-15，见 spec「待真机验证」）
//! - `isTemporary: true` 被接受，且页位已满（`canAddCustomPage: false`）时照样建成
//! - POST 建页 / PUT 改写后该页**自动成为当前页**，无需再 PUT `currentpage`
//! - 临时页**不会互相顶掉**：每次新建都会多一页，所以换人时原地改写自己建的那一页
//! - 删掉当前页后客户端处于「无当前页」——本模块任何分支都不 DELETE
//!
//! 「自己建的页」= `isTemporary && name 以 " (RA)" 结尾`。按名字认而不是记 page id：
//! 进程重启后照样认得出来；用户的持久页即使同名也因 `isTemporary=false` 不会被误认。

use crate::lcu::util::http::{
    lcu_get, lcu_get_with_status, lcu_post_no_retry, lcu_put, LcuWriteError,
};
use crate::opgg::detail::RuneBuild;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::Emitter;

#[derive(Clone, Copy, Default, Debug, Serialize, PartialEq)]
pub struct RuneControl {
    paused: bool,
    revision: u64,
    #[serde(skip)]
    resuming: bool,
}

impl RuneControl {
    fn change(&mut self, paused: bool) {
        self.resuming = self.paused && !paused;
        self.paused = paused;
        self.revision += 1;
    }

    pub fn ticket(self) -> Option<u64> {
        (!self.paused).then_some(self.revision)
    }

    fn observe(&mut self, ticket: u64, current: CurrentPage, persistent: bool) -> CurrentPage {
        if self.ticket() != Some(ticket) {
            return CurrentPage::Unknown;
        }
        if std::mem::take(&mut self.resuming) {
            return if persistent || current == CurrentPage::UserOwned {
                CurrentPage::Reclaimable
            } else {
                current
            };
        }
        if persistent || current == CurrentPage::UserOwned {
            self.change(true);
            return CurrentPage::UserOwned;
        }
        current
    }
}

static CONTROL: Mutex<RuneControl> = Mutex::new(RuneControl {
    paused: false,
    revision: 0,
    resuming: false,
});
static WRITE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tauri::command]
pub fn get_rune_control() -> RuneControl {
    *CONTROL.lock().unwrap_or_else(|err| err.into_inner())
}

fn change_control(app: &tauri::AppHandle, revision: u64, paused: bool) -> RuneControl {
    let mut state = CONTROL.lock().unwrap_or_else(|err| err.into_inner());
    if state.revision == revision && state.paused != paused {
        state.change(paused);
        let _ = app.emit("rune-control", *state);
    }
    *state
}

#[tauri::command]
pub async fn set_rune_paused(
    app: tauri::AppHandle,
    paused: bool,
    revision: u64,
) -> Result<RuneControl, String> {
    if crate::lcu::api::phase::get_phase().await? != crate::constant::game::CHAMPSELECT {
        return Err("当前不在选人阶段".into());
    }
    change_control(&app, revision, paused);
    let _write = WRITE.lock().await;
    Ok(get_rune_control())
}

pub fn observe_page(
    app: &tauri::AppHandle,
    ticket: u64,
    page: Option<&PerkPage>,
    rune: &RuneBuild,
) -> CurrentPage {
    let mut state = CONTROL.lock().unwrap_or_else(|err| err.into_inner());
    let current = state.observe(
        ticket,
        inspect_current_page(page, rune),
        page.is_some_and(|page| !page.is_temporary),
    );
    if current == CurrentPage::UserOwned {
        let _ = app.emit("rune-control", *state);
    }
    current
}

/// 页名后缀：认领「自己建的页」的唯一标记
const PAGE_NAME_SUFFIX: &str = " (RA)";

/// 写入结果（前端据 `reason` 给出文案）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ApplyRuneResult {
    pub ok: bool,
    pub page_id: Option<i64>,
    /// `page_limit_full` | `lcu_rejected` | `lcu_unavailable`
    pub reason: Option<String>,
}

/// LCU 符文页（只解出认领与内容比对所需的字段）
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct PerkPage {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_temporary: bool,
    #[serde(default)]
    pub primary_style_id: i32,
    #[serde(default)]
    pub sub_style_id: i32,
    #[serde(default)]
    pub selected_perk_ids: Vec<i32>,
    /// 客户端符文推荐器写这一页时填的英雄 ID；不是它写的为 0。
    ///
    /// 真机（2026-11-21）：推荐器在开局前 9 秒原地改写了我们的页，改写后
    /// `recommendationChampionId: 145`、`runeRecommendationId: "2026-11-08.000799"`，
    /// 页名变成「虚空之女 - 强攻」。我们自己写的页这两个字段都是空的。
    #[serde(default)]
    pub recommendation_champion_id: i32,
    /// 客户端符文推荐器的推荐编号；不是它写的为空串
    #[serde(default)]
    pub rune_recommendation_id: String,
}

impl PerkPage {
    /// 这一页的当前内容是不是客户端符文推荐器写的。
    fn written_by_recommender(&self) -> bool {
        self.recommendation_champion_id > 0 || !self.rune_recommendation_id.is_empty()
    }

    /// 这一页是否还挂着我们的页名（推荐器改写时会连名字一起改掉）。
    fn has_our_name(&self) -> bool {
        self.name.ends_with(PAGE_NAME_SUFFIX)
    }
}

/// `POST /lol-perks/v1/pages` / `PUT /lol-perks/v1/pages/{id}` 的请求体
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PageBody {
    pub name: String,
    pub is_temporary: bool,
    pub primary_style_id: i32,
    pub sub_style_id: i32,
    pub selected_perk_ids: Vec<i32>,
    /// 实测 POST / PUT 都会自动选中，这里只是如实表达意图
    pub current: bool,
}

/// 写入计划：原地改写自己的页，或新建
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WritePlan {
    Update(i64),
    Create,
}

/// 幂等键 = 本次要写入的内容（页名由英雄 + 分路决定，页内容由两个系 + 9 个符文决定）。
///
/// 模式 / 段位不单列：它们只通过 `perk_ids` 影响写入内容——换段位但构筑不变时再写一次
/// 毫无意义，只会让客户端多一次可见的切页。
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct AppliedKey {
    pub champion_id: i32,
    pub position: String,
    pub primary_style_id: i32,
    pub sub_style_id: i32,
    pub perk_ids: Vec<i32>,
}

impl AppliedKey {
    pub fn of(champion_id: i32, position: &str, rune: &RuneBuild) -> Self {
        Self {
            champion_id,
            position: position.to_string(),
            primary_style_id: rune.primary_style_id,
            sub_style_id: rune.sub_style_id,
            perk_ids: rune.perk_ids(),
        }
    }
}

/// 本次选人期我们建/改的那一页的 id。
///
/// 只按名字认页不够：真机实测客户端自带的符文推荐器（`rune-recommender-auto-select`）
/// 会把**当前的临时页原地改写**成它自己的推荐，连名字一起改成「{英雄称号} - {基石}」，
/// 我们那一页于是再也认不回来，每局都会新建一页。记下 id 后同一选人期内始终改写同一页。
static OWNED_PAGE_ID: Mutex<Option<i64>> = Mutex::new(None);

/// 本次选人期我们写的那一页（换局后清空）
pub fn owned_page_id() -> Option<i64> {
    *OWNED_PAGE_ID.lock().unwrap_or_else(|p| p.into_inner())
}

fn remember_owned_page(id: i64) {
    *OWNED_PAGE_ID.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
}

/// 最近一次成功写入的内容：手动与自动应用共用，自动任务据此跳过重复写入，
/// 前端据此显示「已应用」。
static LAST_APPLIED: Mutex<Option<AppliedKey>> = Mutex::new(None);

/// 记录一次成功写入
pub fn record_applied(key: AppliedKey) {
    *LAST_APPLIED.lock().unwrap_or_else(|p| p.into_inner()) = Some(key);
}

/// 最近一次成功写入的那套符文本体（与 [`LAST_APPLIED`] 同步写入、同步清空）。
///
/// 幂等键里只有符文 ID，不足以重新写一遍；守护任务被抢后要原样补写，所以把整套存下来。
static LAST_APPLIED_RUNE: Mutex<Option<RuneBuild>> = Mutex::new(None);

/// 最近一次成功写入的内容及符文本体；本次选人期还没写过为 `None`
pub fn last_applied_rune() -> Option<(AppliedKey, RuneBuild)> {
    let key = last_applied()?;
    let rune = LAST_APPLIED_RUNE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()?;
    Some((key, rune))
}

/// 最近一次成功写入的内容
pub fn last_applied() -> Option<AppliedKey> {
    LAST_APPLIED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// 本次选人期被用户手动接管的 `(champion_id, position)`。
///
/// 自动任务按「写入内容」判重：用户手动写了别的方案后，自动方案与 `LAST_APPLIED` 不同，
/// 下一 tick 就会把页写回去——与用户抢方向盘。手动应用成功即记下，自动任务对同一英雄
/// 同一分路不再写入（沿用 BP「你已接管，本阶段不再自动」的先例）。
static MANUAL_OVERRIDE: Mutex<Option<(i32, String)>> = Mutex::new(None);

/// 记录一次手动接管（仅手动应用路径调用）
pub fn mark_manual_override(champion_id: i32, position: &str) {
    *MANUAL_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) =
        Some((champion_id, position.to_string()));
}

/// 该英雄该分路本次选人期是否已被手动接管
pub fn is_manual_override(champion_id: i32, position: &str) -> bool {
    override_matches(
        &MANUAL_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()),
        champion_id,
        position,
    )
}

fn override_matches(stored: &Option<(i32, String)>, champion_id: i32, position: &str) -> bool {
    stored
        .as_ref()
        .is_some_and(|(c, p)| *c == champion_id && p == position)
}

/// 清空写入记录、手动接管与自有页 id（离开选人期时调用：三者的生命周期都是一次选人期）
pub fn clear_applied() {
    let mut control = CONTROL.lock().unwrap_or_else(|err| err.into_inner());
    control.change(false);
    control.resuming = false;
    *LAST_APPLIED.lock().unwrap_or_else(|p| p.into_inner()) = None;
    *LAST_APPLIED_RUNE.lock().unwrap_or_else(|p| p.into_inner()) = None;
    *MANUAL_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) = None;
    *OWNED_PAGE_ID.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// `get_last_applied_rune` 的返回：写入内容（扁平展开，前端沿用原字段）+ 是否已被手动接管
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct LastAppliedRune {
    #[serde(flatten)]
    pub key: AppliedKey,
    /// 该写入的英雄 + 分路是否已被手动接管——前端据此不再显示「自动应用中…」
    pub manual_override: bool,
}

fn last_applied_view(
    last: Option<AppliedKey>,
    manual: Option<(i32, String)>,
) -> Option<LastAppliedRune> {
    last.map(|key| LastAppliedRune {
        manual_override: override_matches(&manual, key.champion_id, &key.position),
        key,
    })
}

/// LCU 分路 → 页名里的中文位置；大乱斗 / 未知返回 None（页名省略位置段）
fn position_label(position: &str) -> Option<&'static str> {
    match position {
        "top" => Some("上单"),
        "jungle" => Some("打野"),
        "middle" => Some("中单"),
        "bottom" => Some("下路"),
        "utility" => Some("辅助"),
        _ => None,
    }
}

/// 页名：`{英雄中文名} · {位置中文名} (RA)`，无位置时 `{英雄中文名} (RA)`
pub fn page_name(champion_name: &str, position: &str) -> String {
    match position_label(position) {
        Some(label) => format!("{} · {}{}", champion_name, label, PAGE_NAME_SUFFIX),
        None => format!("{}{}", champion_name, PAGE_NAME_SUFFIX),
    }
}

/// 构造写入请求体：`selectedPerkIds` = 主系 4 ++ 副系 2 ++ 属性 3
pub fn page_body(name: String, rune: &RuneBuild) -> PageBody {
    PageBody {
        name,
        is_temporary: true,
        primary_style_id: rune.primary_style_id,
        sub_style_id: rune.sub_style_id,
        selected_perk_ids: rune.perk_ids(),
        current: true,
    }
}

/// 找到自己建的临时页就原地改写，否则新建。
///
/// 认页优先级：本选人期记下的 `owned` id（客户端改过名也认得出）→ 页名后缀（进程重启
/// 后的兜底）→ 新建。两条都只认临时页，绝不碰用户的持久页。
pub fn plan_write(pages: &[PerkPage], owned: Option<i64>) -> WritePlan {
    let by_id = owned.and_then(|id| pages.iter().find(|p| p.id == id && p.is_temporary));
    let by_name = || {
        pages
            .iter()
            .find(|p| p.is_temporary && p.name.ends_with(PAGE_NAME_SUFFIX))
    };
    by_id
        .or_else(by_name)
        .map_or(WritePlan::Create, |p| WritePlan::Update(p.id))
}

/// 客户端存下来的 `selectedPerkIds` 是否就是这套构筑。
///
/// 不能整串直接比：副系那两个是从不同行各选一个，客户端会按行归一化顺序（写进去
/// `[8401, 8473]`，读回来可能是 `[8473, 8401]`）。主系 4 个（首个是基石）与属性碎片
/// 3 个都按行定位，顺序必须严格一致。长度不是 9 的（非常规页）退回严格比较。
pub fn perk_ids_equivalent(stored: &[i32], want: &[i32]) -> bool {
    if stored.len() != 9 || want.len() != 9 {
        return stored == want;
    }
    let mut stored_sub = [stored[4], stored[5]];
    let mut want_sub = [want[4], want[5]];
    stored_sub.sort_unstable();
    want_sub.sort_unstable();
    stored[..4] == want[..4] && stored_sub == want_sub && stored[6..] == want[6..]
}

/// 客户端当前页相对「我们要写的这套」的处境。
///
/// 自动任务据此判断该不该补写：客户端的符文推荐器会在我们写完之后再把当前的临时页
/// 改成它的推荐（真机时序见 `docs` 与 PR 记录），只看我们自己记的 `LAST_APPLIED`
/// 是看不见这件事的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurrentPage {
    /// 当前页就是我们要的内容——不必再写
    Matches,
    /// 内容不是我们要的，且那一页可以抢回：临时页（客户端推荐器的暂存页，或被它
    /// 原地改写的我们那一页），或客户端处于「无当前页」
    Reclaimable,
    /// 是用户自己的决定——当成用户接管，不抢方向盘。两种情况：
    /// 用户切到了自己的持久页；或用户在客户端里亲手改了我们那一页
    /// （页名还是我们的、也没有推荐器的标记，只是内容变了）
    UserOwned,
    /// 读不到当前页（客户端抖动 / 端点异常）——按老行为走，不因为观测失败改变决策
    Unknown,
}

/// 判断当前页的处境（`current` 为 `None` 即客户端处于「无当前页」）
pub fn inspect_current_page(current: Option<&PerkPage>, rune: &RuneBuild) -> CurrentPage {
    let Some(page) = current else {
        return CurrentPage::Reclaimable;
    };
    let same = page.primary_style_id == rune.primary_style_id
        && page.sub_style_id == rune.sub_style_id
        && perk_ids_equivalent(&page.selected_perk_ids, &rune.perk_ids());
    if same {
        CurrentPage::Matches
    } else if !page.is_temporary {
        CurrentPage::UserOwned
    } else if page.has_our_name() && !page.written_by_recommender() {
        // 页名没变、也没有推荐器的标记：改内容的只能是用户自己在客户端里动的手。
        // 推荐器改写时会同时改名并打上标记（见 PerkPage 字段注释），两个信号任一出现都算它干的。
        CurrentPage::UserOwned
    } else {
        CurrentPage::Reclaimable
    }
}

/// 守护任务本 tick 要不要把页抢回来。
///
/// 只在「页被推荐器之类的改走了」时动手；用户自己换页 / 改页、读不到当前页、
/// 或已经抢到上限时都不动。
///
/// # 参数
/// - `current`: 当前页相对「我们最后写的那套」的处境
/// - `reasserts`: 本选人期这套内容已经抢回过几次
/// - `limit`: 抢回次数上限
pub fn guard_should_reassert(current: CurrentPage, reasserts: u32, limit: u32) -> bool {
    current == CurrentPage::Reclaimable && reasserts < limit
}

/// 读客户端当前页；「无当前页」返回 `Ok(None)`。
///
/// 用带状态码的 GET：`lcu_get` 会把 404 与「客户端没开」压成同一句错误，而这里
/// 「无当前页」是要区分对待的正常状态（删掉当前页后客户端就处于这个状态）。
pub async fn fetch_current_page() -> Result<Option<PerkPage>, String> {
    let (status, body) = lcu_get_with_status("lol-perks/v1/currentpage").await?;
    match status {
        404 => Ok(None),
        200 if body.trim().is_empty() || body.trim() == "null" => Ok(None),
        200 => serde_json::from_str::<PerkPage>(&body)
            .map(Some)
            .map_err(|e| format!("解析当前符文页失败: {}", e)),
        other => Err(format!("当前符文页 HTTP {}", other)),
    }
}

/// 失败分类（前端据此给文案）。页数上限的判定依据是真机原始响应
/// `{"errorCode":"RPC_ERROR","httpStatus":400,"message":"Max pages reached"}`。
pub fn classify_failure(err: &LcuWriteError) -> &'static str {
    match err {
        LcuWriteError::Rejected { body, .. } if body.to_lowercase().contains("max pages") => {
            "page_limit_full"
        }
        LcuWriteError::Rejected { .. } | LcuWriteError::Decode(_) => "lcu_rejected",
        LcuWriteError::Transport(_) => "lcu_unavailable",
    }
}

/// 英雄中文名（「亚索」而非称号「疾风剑豪」），资源未就绪时退回「英雄{id}」
fn champion_display_name(champion_id: i32) -> String {
    let cache = crate::lcu::api::asset::CHAMPION_CACHE
        .read()
        .unwrap_or_else(|p| p.into_inner());
    cache
        .get(&(champion_id as i64))
        .map(|c| {
            if c.description.is_empty() {
                c.name.clone()
            } else {
                c.description.clone()
            }
        })
        .unwrap_or_else(|| format!("英雄{}", champion_id))
}

fn failed(reason: &str) -> ApplyRuneResult {
    ApplyRuneResult {
        ok: false,
        page_id: None,
        reason: Some(reason.to_string()),
    }
}

/// 把一套符文写成临时符文页（手动命令与 `apply_runes` 自动化共用）。
///
/// 流程：GET 全部页 → 有自己的页则 PUT 原地改写，否则 POST 新建（不重试）→ 成功记录幂等键。
/// **任何分支都不发起 DELETE**；失败只返回分类，不做补救性写操作。
async fn apply_rune_page_core(
    champion_id: i32,
    position: &str,
    rune: &RuneBuild,
    revision: u64,
) -> ApplyRuneResult {
    let body = page_body(
        page_name(&champion_display_name(champion_id), position),
        rune,
    );

    let pages = match lcu_get::<Vec<PerkPage>>("lol-perks/v1/pages").await {
        Ok(p) => p,
        Err(e) => {
            log::warn!("apply rune page: list pages failed: {}", e);
            return failed("lcu_unavailable");
        }
    };

    if get_rune_control().revision != revision {
        return failed("cancelled");
    }
    let result = match plan_write(&pages, owned_page_id()) {
        WritePlan::Update(id) => {
            lcu_put::<serde_json::Value, _>(&format!("lol-perks/v1/pages/{}", id), &body)
                .await
                .map(|_| id)
        }
        WritePlan::Create => lcu_post_no_retry::<PerkPage, _>("lol-perks/v1/pages", &body)
            .await
            .map(|p| p.id),
    };

    match result {
        Ok(page_id) => {
            log::info!(
                "rune page applied: {} (page {}, champion {})",
                body.name,
                page_id,
                champion_id
            );
            let mut control = CONTROL.lock().unwrap_or_else(|err| err.into_inner());
            if control.revision != revision {
                return failed("cancelled");
            }
            control.resuming = false;
            remember_owned_page(page_id);
            record_applied(AppliedKey::of(champion_id, position, rune));
            *LAST_APPLIED_RUNE.lock().unwrap_or_else(|p| p.into_inner()) = Some(rune.clone());
            ApplyRuneResult {
                ok: true,
                page_id: Some(page_id),
                reason: None,
            }
        }
        Err(e) => {
            log::warn!("apply rune page failed: {}", e);
            failed(classify_failure(&e))
        }
    }
}

pub async fn apply_automatic(
    ticket: u64,
    champion_id: i32,
    position: &str,
    rune: &RuneBuild,
) -> Option<ApplyRuneResult> {
    let _write = WRITE.lock().await;
    if get_rune_control().ticket() != Some(ticket) {
        return None;
    }
    let result = apply_rune_page_core(champion_id, position, rune, ticket).await;
    (get_rune_control().ticket() == Some(ticket)).then_some(result)
}

/// 把推荐符文写成客户端的临时符文页。
///
/// # 参数
/// - `champion_id`: 英雄 ID（决定页名）
/// - `position`: 构筑的分路（LCU 小写，大乱斗 "none"）
/// - `rune`: 要写入的那套符文
///
/// # 返回值
/// 业务失败（页满 / 被拒 / 客户端未连接）走 `ok=false` + `reason`，不是 `Err`。
///
/// 这是**手动**路径：成功后记下手动接管，本次选人期自动任务不再为这个英雄这条路写入。
#[tauri::command]
pub async fn apply_rune_page(
    app: tauri::AppHandle,
    champion_id: i32,
    position: String,
    rune: RuneBuild,
) -> Result<ApplyRuneResult, String> {
    let _write = WRITE.lock().await;
    let revision = {
        let mut control = CONTROL.lock().unwrap_or_else(|err| err.into_inner());
        control.revision += 1;
        let _ = app.emit("rune-control", *control);
        control.revision
    };
    let result = apply_rune_page_core(champion_id, &position, &rune, revision).await;
    if result.ok {
        let mut control = CONTROL.lock().unwrap_or_else(|err| err.into_inner());
        if control.revision == revision {
            mark_manual_override(champion_id, &position);
            control.revision += 1;
            let _ = app.emit("rune-control", *control);
        }
    }
    Ok(result)
}

/// 本次选人期最近一次成功写入的内容与是否已被手动接管（推荐栏挂载时据此恢复状态）。
///
/// 记录的生命周期 = 一次选人期：`game_state_monitor` 与 `apply_runes` 任务在离开
/// 选人期时都会清空，不会把上一局的写入误报成本局已应用。
#[tauri::command]
pub fn get_last_applied_rune() -> Option<LastAppliedRune> {
    let manual = MANUAL_OVERRIDE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    last_applied_view(last_applied(), manual)
}

#[cfg(test)]
mod tests {
    #[test]
    fn takeover_persists_until_explicit_resume_and_only_bypasses_once() {
        use super::CurrentPage::*;
        for (page, persistent) in [(UserOwned, false), (Matches, true)] {
            let mut state = super::RuneControl::default();
            assert_eq!(state.observe(0, page, persistent), UserOwned);
            assert!(state.ticket().is_none());
            state.change(false);
            let ticket = state.ticket().unwrap();
            assert_eq!(state.observe(0, page, persistent), Unknown);
            assert_eq!(state.observe(ticket, page, persistent), Reclaimable);
            assert_eq!(state.observe(ticket, page, persistent), UserOwned);
            assert!(state.paused);
        }
    }
    #[test]
    fn pause_invalidates_pending_work_even_after_resume_and_new_round() {
        let mut state = super::RuneControl::default();
        let pending = state.ticket().unwrap();
        state.change(true);
        assert_eq!(state.ticket(), None);
        state.change(false);
        assert_ne!(state.ticket(), Some(pending));
        let resumed = state.ticket().unwrap();
        state.change(false);
        assert_ne!(state.ticket(), Some(resumed));
    }
    use super::*;
    use crate::lcu::util::http::LcuWriteError;

    fn rune() -> RuneBuild {
        RuneBuild {
            primary_style_id: 8000,
            sub_style_id: 8400,
            primary_perk_ids: vec![8008, 9101, 9104, 8299],
            sub_perk_ids: vec![8444, 8451],
            stat_mod_ids: vec![5005, 5008, 5001],
            play: 24385,
            win: 11314,
            pick_rate: 0.3229,
        }
    }

    fn page(id: i64, name: &str, is_temporary: bool) -> PerkPage {
        PerkPage {
            id,
            name: name.into(),
            is_temporary,
            primary_style_id: 0,
            sub_style_id: 0,
            selected_perk_ids: vec![],
            ..PerkPage::default()
        }
    }

    /// 内容 = `rune()` 的一页（客户端读回来的样子）
    fn page_of(id: i64, is_temporary: bool, perk_ids: Vec<i32>) -> PerkPage {
        PerkPage {
            id,
            name: "随便".into(),
            is_temporary,
            primary_style_id: 8000,
            sub_style_id: 8400,
            selected_perk_ids: perk_ids,
            ..PerkPage::default()
        }
    }

    #[test]
    fn page_body_should_concat_perks_in_lcu_order() {
        let body = page_body("亚索 · 中单 (RA)".into(), &rune());
        assert_eq!(
            body.selected_perk_ids,
            vec![8008, 9101, 9104, 8299, 8444, 8451, 5005, 5008, 5001]
        );
        assert!(body.is_temporary, "必须是临时页：不占页位、不碰用户的页");
    }

    #[test]
    fn page_body_should_serialize_with_lcu_field_names() {
        let json = serde_json::to_value(page_body("n (RA)".into(), &rune())).unwrap();
        assert_eq!(json["isTemporary"], true);
        assert_eq!(json["primaryStyleId"], 8000);
        assert_eq!(json["subStyleId"], 8400);
        assert_eq!(json["selectedPerkIds"].as_array().unwrap().len(), 9);
        assert_eq!(json["name"], "n (RA)");
    }

    #[test]
    fn page_name_should_include_position_label() {
        assert_eq!(page_name("亚索", "middle"), "亚索 · 中单 (RA)");
        assert_eq!(page_name("锤石", "utility"), "锤石 · 辅助 (RA)");
    }

    #[test]
    fn page_name_should_omit_position_for_aram() {
        assert_eq!(page_name("亚索", "none"), "亚索 (RA)");
        assert_eq!(page_name("亚索", ""), "亚索 (RA)");
    }

    #[test]
    fn plan_should_update_own_temporary_page_in_place() {
        // 实测临时页不会互相顶掉：每次都新建会让符文页下拉越堆越长
        let pages = vec![
            page(1, "卡莎丛刃", false),
            page(2, "亚索 · 中单 (RA)", true),
        ];
        assert_eq!(plan_write(&pages, None), WritePlan::Update(2));
    }

    #[test]
    fn plan_should_prefer_remembered_page_id_over_name() {
        // 客户端推荐器把我们那页改名成「{英雄称号} - {基石}」后，只认名字就会漏掉它，
        // 于是每局新建一页；记下的 id 必须优先。
        let pages = vec![
            page(1, "奥术先驱 - 冥火之触", true),
            page(2, "亚索 · 中单 (RA)", true),
        ];
        assert_eq!(plan_write(&pages, Some(1)), WritePlan::Update(1));
    }

    #[test]
    fn plan_should_fall_back_to_name_when_remembered_page_is_gone() {
        let pages = vec![page(2, "亚索 · 中单 (RA)", true)];
        assert_eq!(plan_write(&pages, Some(999)), WritePlan::Update(2));
    }

    #[test]
    fn plan_should_never_claim_a_persistent_page_by_id() {
        // 记的 id 万一落到用户的持久页上（客户端把临时页转正之类），也绝不改写
        let pages = vec![page(1, "我的页", false)];
        assert_eq!(plan_write(&pages, Some(1)), WritePlan::Create);
    }

    #[test]
    fn plan_should_never_touch_user_or_client_pages() {
        // 用户自己的持久页即使同名也不认；客户端推荐符文建的临时页没有我们的后缀
        let pages = vec![page(1, "我的页 (RA)", false), page(2, "推荐符文", true)];
        assert_eq!(plan_write(&pages, None), WritePlan::Create);
        assert_eq!(plan_write(&[], None), WritePlan::Create);
    }

    #[test]
    fn perk_ids_should_ignore_sub_perk_order_only() {
        let want = rune().perk_ids();
        let mut swapped = want.clone();
        swapped.swap(4, 5);
        assert!(
            perk_ids_equivalent(&swapped, &want),
            "副系两个是不同行各选一个，客户端会按行归一化顺序，不能算不一致"
        );

        let mut other_keystone = want.clone();
        other_keystone[0] = 8214;
        assert!(
            !perk_ids_equivalent(&other_keystone, &want),
            "基石被换掉必须算不一致——这正是要抢回的情形"
        );

        let mut other_shard = want.clone();
        other_shard[8] = 5011;
        assert!(
            !perk_ids_equivalent(&other_shard, &want),
            "属性碎片按行定位"
        );

        let mut swapped_primary = want.clone();
        swapped_primary.swap(1, 2);
        assert!(
            !perk_ids_equivalent(&swapped_primary, &want),
            "主系按行定位"
        );
    }

    #[test]
    fn current_page_should_match_when_client_normalized_sub_order() {
        let mut ids = rune().perk_ids();
        ids.swap(4, 5);
        let page = page_of(7, true, ids);
        assert_eq!(
            inspect_current_page(Some(&page), &rune()),
            CurrentPage::Matches
        );
    }

    #[test]
    fn current_page_should_be_reclaimable_when_temporary_page_was_rewritten() {
        // 真机：客户端推荐器把我们那页的基石改成 8214 召唤艾黎，页仍是临时页
        let mut ids = rune().perk_ids();
        ids[0] = 8214;
        let page = page_of(7, true, ids);
        assert_eq!(
            inspect_current_page(Some(&page), &rune()),
            CurrentPage::Reclaimable
        );
    }

    #[test]
    fn current_page_should_be_reclaimable_when_recommender_rewrote_our_page() {
        // 真机 2026-11-21：推荐器原地改写我们的页，改名并打上推荐标记
        let raw = r#"{"id":898719904,"name":"虚空之女 - 强攻","isTemporary":true,
            "primaryStyleId":8000,"subStyleId":8100,
            "selectedPerkIds":[8005,8009,9103,8014,8139,8135,5005,5008,5001],
            "recommendationChampionId":145,"runeRecommendationId":"2026-11-08.000799"}"#;
        let page: PerkPage = serde_json::from_str(raw).unwrap();

        assert!(page.written_by_recommender());
        assert_eq!(
            inspect_current_page(Some(&page), &rune()),
            CurrentPage::Reclaimable
        );
    }

    #[test]
    fn current_page_should_be_reclaimable_when_recommender_kept_our_name() {
        // 两个信号任一出现都算推荐器：即使它哪天不改名了，标记还在
        let mut ids = rune().perk_ids();
        ids[0] = 8214;
        let mut page = page_of(7, true, ids);
        page.name = "卡莎 · 下路 (RA)".into();
        page.recommendation_champion_id = 145;

        assert_eq!(
            inspect_current_page(Some(&page), &rune()),
            CurrentPage::Reclaimable
        );
    }

    #[test]
    fn current_page_should_be_user_owned_when_user_edited_our_page_in_client() {
        // 用户在客户端里把我们那页的基石改了：页名还是我们的，没有推荐器标记
        let mut ids = rune().perk_ids();
        ids[0] = 8214;
        let mut page = page_of(7, true, ids);
        page.name = "卡莎 · 下路 (RA)".into();

        assert_eq!(
            inspect_current_page(Some(&page), &rune()),
            CurrentPage::UserOwned
        );
    }

    #[test]
    fn guard_should_reassert_only_reclaimable_pages_within_limit() {
        assert!(guard_should_reassert(CurrentPage::Reclaimable, 0, 5));
        assert!(guard_should_reassert(CurrentPage::Reclaimable, 4, 5));
        assert!(!guard_should_reassert(CurrentPage::Reclaimable, 5, 5));
        assert!(!guard_should_reassert(CurrentPage::Matches, 0, 5));
        assert!(!guard_should_reassert(CurrentPage::UserOwned, 0, 5));
        assert!(!guard_should_reassert(CurrentPage::Unknown, 0, 5));
    }

    #[test]
    fn current_page_should_be_reclaimable_when_client_has_no_current_page() {
        assert_eq!(
            inspect_current_page(None, &rune()),
            CurrentPage::Reclaimable
        );
    }

    #[test]
    fn current_page_should_be_user_owned_when_a_persistent_page_is_selected() {
        // 用户自己切到了自己的页：内容不是我们的，但那是人的决定，不抢
        let page = page_of(
            7,
            false,
            vec![8229, 8226, 8210, 8237, 8009, 8014, 5005, 5008, 5011],
        );
        assert_eq!(
            inspect_current_page(Some(&page), &rune()),
            CurrentPage::UserOwned
        );
    }

    #[test]
    fn current_page_should_compare_styles_too() {
        let mut page = page_of(7, true, rune().perk_ids());
        page.sub_style_id = 8300;
        assert_eq!(
            inspect_current_page(Some(&page), &rune()),
            CurrentPage::Reclaimable
        );
    }

    #[test]
    fn classify_should_detect_page_limit_from_real_lcu_body() {
        // 2026-09-15 真机：页位 2/2 时建持久页的原始响应
        let err = LcuWriteError::Rejected {
            status: 400,
            body: r#"{"errorCode":"RPC_ERROR","httpStatus":400,"implementationDetails":{},"message":"Max pages reached"}"#.into(),
        };
        assert_eq!(classify_failure(&err), "page_limit_full");
    }

    #[test]
    fn classify_should_separate_rejection_from_unreachable_client() {
        let rejected = LcuWriteError::Rejected {
            status: 400,
            body: r#"{"message":"Invalid perk"}"#.into(),
        };
        assert_eq!(classify_failure(&rejected), "lcu_rejected");
        assert_eq!(
            classify_failure(&LcuWriteError::Transport("refused".into())),
            "lcu_unavailable"
        );
    }

    #[test]
    fn override_should_match_same_champion_and_position_only() {
        let stored = Some((157, "middle".to_string()));
        assert!(override_matches(&stored, 157, "middle"));
        assert!(
            !override_matches(&stored, 86, "middle"),
            "换了英雄就不再算接管"
        );
        assert!(!override_matches(&stored, 157, "top"));
        assert!(!override_matches(&None, 157, "middle"));
    }

    #[test]
    fn last_applied_view_should_flatten_key_and_flag_override() {
        let key = AppliedKey::of(157, "middle", &rune());
        let view = last_applied_view(Some(key.clone()), Some((157, "middle".into()))).unwrap();
        assert!(view.manual_override);
        let json = serde_json::to_value(&view).unwrap();
        // 前端沿用原来的扁平字段（champion_id / perk_ids ...），只多一个 manual_override
        assert_eq!(json["champion_id"], 157);
        assert_eq!(json["perk_ids"].as_array().unwrap().len(), 9);
        assert_eq!(json["manual_override"], true);

        let other = last_applied_view(Some(key), Some((86, "middle".into()))).unwrap();
        assert!(!other.manual_override);
        assert!(last_applied_view(None, Some((157, "middle".into()))).is_none());
    }

    #[test]
    fn applied_key_should_equal_only_for_identical_write_content() {
        let a = AppliedKey::of(157, "middle", &rune());
        assert_eq!(a, AppliedKey::of(157, "middle", &rune()));

        assert_ne!(a, AppliedKey::of(86, "middle", &rune()), "换人");
        assert_ne!(a, AppliedKey::of(157, "top", &rune()), "换分路（页名变了）");
        let mut other = rune();
        other.stat_mod_ids[2] = 5011;
        assert_ne!(a, AppliedKey::of(157, "middle", &other), "构筑内容变了");
    }
}
