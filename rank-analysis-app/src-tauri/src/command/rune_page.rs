//! # 符文页写入
//!
//! 手动和自动应用共用一张常规页，避免客户端推荐器原地改写临时页。

use crate::lcu::util::http::{lcu_get, lcu_post_no_retry, lcu_put, LcuWriteError};
use crate::opgg::detail::RuneBuild;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::Emitter;

#[derive(Clone, Copy, Default, Debug, Serialize, PartialEq)]
pub struct RuneControl {
    paused: bool,
    revision: u64,
}

impl RuneControl {
    fn change(&mut self, paused: bool) {
        self.paused = paused;
        self.revision += 1;
    }

    pub fn ticket(self) -> Option<u64> {
        (!self.paused).then_some(self.revision)
    }
}

static CONTROL: Mutex<RuneControl> = Mutex::new(RuneControl {
    paused: false,
    revision: 0,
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

/// 写入结果（前端据 `reason` 给出文案）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ApplyRuneResult {
    pub ok: bool,
    pub page_id: Option<i64>,
    /// `page_limit_full` | `lcu_rejected` | `lcu_unavailable`
    pub reason: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PerkPage {
    pub id: i64,
    #[serde(default)]
    pub is_temporary: bool,
    #[serde(default)]
    pub is_editable: bool,
    pub order: Option<i64>,
}

/// `POST /lol-perks/v1/pages` / `PUT /lol-perks/v1/pages/{id}` 的请求体
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PageBody {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<i64>,
    pub is_temporary: bool,
    pub primary_style_id: i32,
    pub sub_style_id: i32,
    pub selected_perk_ids: Vec<i32>,
    /// 实测 POST / PUT 都会自动选中，这里只是如实表达意图
    pub current: bool,
}

/// 幂等键 = 英雄、分路和本次要写入的符文。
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

/// 最近一次成功写入的内容：手动与自动应用共用，自动任务据此跳过重复写入，
/// 前端据此显示「已应用」。
static LAST_APPLIED: Mutex<Option<AppliedKey>> = Mutex::new(None);

/// 记录一次成功写入
pub fn record_applied(key: AppliedKey) {
    *LAST_APPLIED.lock().unwrap_or_else(|p| p.into_inner()) = Some(key);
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

/// 离开选人期时清空写入记录和手动接管状态。
pub fn clear_applied() {
    let mut control = CONTROL.lock().unwrap_or_else(|err| err.into_inner());
    control.change(false);
    *LAST_APPLIED.lock().unwrap_or_else(|p| p.into_inner()) = None;
    *MANUAL_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) = None;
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

fn page_name(champion_id: i32) -> String {
    let cache = crate::lcu::api::asset::CHAMPION_CACHE
        .read()
        .unwrap_or_else(|err| err.into_inner());
    let champion = cache.get(&i64::from(champion_id));
    let name = champion
        .map(|entry| entry.name.as_str())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            crate::constant::game::CHAMPION_MAP
                .get(&u16::try_from(champion_id).ok()?)
                .map(|entry| entry.label)
        })
        .or_else(|| champion.map(|entry| entry.description.as_str()))
        .filter(|name| !name.is_empty());
    match name {
        Some(name) => format!("{name}（RA）"),
        None => format!("英雄{champion_id}（RA）"),
    }
}

fn page_body(champion_id: i32, rune: &RuneBuild, target: Option<&PerkPage>) -> PageBody {
    PageBody {
        name: page_name(champion_id),
        order: target.and_then(|page| page.order),
        is_temporary: false,
        primary_style_id: rune.primary_style_id,
        sub_style_id: rune.sub_style_id,
        selected_perk_ids: rune.perk_ids(),
        current: true,
    }
}

fn last_editable_page(pages: &[PerkPage]) -> Option<&PerkPage> {
    pages
        .iter()
        .filter(|page| page.is_editable && !page.is_temporary)
        .max_by_key(|page| page.order)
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

fn failed(reason: &str) -> ApplyRuneResult {
    ApplyRuneResult {
        ok: false,
        page_id: None,
        reason: Some(reason.to_string()),
    }
}

/// 手动命令与自动任务共用一张常规页。
///
/// 优先更新最后一张可编辑常规页，没有时才新建。
/// **任何分支都不发起 DELETE**；失败只返回分类，不做补救性写操作。
async fn apply_rune_page_core(
    champion_id: i32,
    position: &str,
    rune: &RuneBuild,
    revision: u64,
) -> ApplyRuneResult {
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
    let target = last_editable_page(&pages);
    let body = page_body(champion_id, rune, target);
    let result = match target {
        Some(page) => {
            lcu_put::<serde_json::Value, _>(&format!("lol-perks/v1/pages/{}", page.id), &body)
                .await
                .map(|_| page.id)
        }
        None => lcu_post_no_retry::<PerkPage, _>("lol-perks/v1/pages", &body)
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
            let control = CONTROL.lock().unwrap_or_else(|err| err.into_inner());
            if control.revision != revision {
                return failed("cancelled");
            }
            record_applied(AppliedKey::of(champion_id, position, rune));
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

/// 把推荐符文写入客户端的最后一张可编辑常规页。
///
/// # 参数
/// - `champion_id`: 英雄 ID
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
/// `game_state_monitor` 在离开选人期时清空记录。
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

    #[test]
    fn page_body_should_concat_perks_in_lcu_order() {
        let body = page_body(157, &rune(), None);
        assert_eq!(
            body.selected_perk_ids,
            vec![8008, 9101, 9104, 8299, 8444, 8451, 5005, 5008, 5001]
        );
        assert!(!body.is_temporary);
    }

    #[test]
    fn page_body_should_serialize_with_lcu_field_names() {
        let json = serde_json::to_value(page_body(157, &rune(), None)).unwrap();
        assert!(json.get("order").is_none());
        assert_eq!(json["isTemporary"], false);
        assert_eq!(json["current"], true);
        assert_eq!(json["primaryStyleId"], 8000);
        assert_eq!(json["subStyleId"], 8400);
        assert_eq!(json["selectedPerkIds"].as_array().unwrap().len(), 9);
        assert_eq!(json["name"], "疾风剑豪（RA）");
    }

    #[test]
    fn last_regular_page_is_renamed_without_changing_order() {
        let pages: Vec<PerkPage> = serde_json::from_value(serde_json::json!([
            {"id": 7, "name": "末页", "isEditable": true, "order": 2},
            {"id": 9, "name": "疾风剑豪（RA）", "isEditable": true, "order": 1},
            {"id": 4, "isEditable": true, "isTemporary": true, "order": 3},
            {"id": 5, "isEditable": false, "order": 4},
            {"id": 6, "order": 5}
        ]))
        .unwrap();
        let target = last_editable_page(&pages).unwrap();
        assert_eq!(target.id, 7);
        let body = page_body(103, &rune(), Some(target));
        assert_eq!(body.name, "九尾妖狐（RA）");
        assert_eq!(body.order, Some(2));
        assert!(last_editable_page(&pages[2..]).is_none());
        assert!(last_editable_page(&[]).is_none());
    }

    #[test]
    fn missing_order_uses_last_editable_page_in_list() {
        let pages: Vec<PerkPage> = serde_json::from_value(serde_json::json!([
            {"id": 9, "isEditable": true},
            {"id": 3, "isEditable": true}
        ]))
        .unwrap();
        assert_eq!(last_editable_page(&pages[..1]).unwrap().id, 9);
        assert_eq!(last_editable_page(&pages).unwrap().id, 3);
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
