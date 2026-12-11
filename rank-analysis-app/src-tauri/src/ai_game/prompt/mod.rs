//! # 局内 / 选人提示词（TS `services/ai/prompts/`）
//!
//! - `shared`：纪律、OP.GG 情报、版本改动、英雄名（TS `prompts/shared/*`、`champion-names.ts`）
//! - `team`：局内整队（含玩家画像 `player-insight.ts`）
//! - `champ_select`：选人期阵容
//!
//! 全部是纯函数：外部数据由编排层预先取齐放进 [`PromptData`]。

pub mod shared;

use std::collections::HashMap;

use crate::fandom::patch_notes::ChampionPatchNote;
use crate::match_analysis::js::js_num_string;
use crate::opgg::data::{ChampionMeta, LaneCounter};

/// 系统提示词（TS `stream.ts#DEFAULT_SYSTEM_PROMPT`，带「所有结论都必须绑定数据证据」）
pub const GAME_SYSTEM_PROMPT: &str = "你是一个LOL游戏分析师，擅长分析玩家战绩和给出游戏建议。请用简洁、专业、直接的中文回复。所有结论都必须绑定数据证据，避免空泛。";

/// OP.GG 数据模式（TS `OpggMode`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpggMode {
    Ranked,
    Aram,
}

impl OpggMode {
    /// TS `queueIdToOpggMode`：450 → aram，其余 → ranked（对局页 `Gaming.vue` 同口径，见决定 2）
    pub fn from_queue_id(queue_id: i32) -> Self {
        if queue_id == 450 {
            OpggMode::Aram
        } else {
            OpggMode::Ranked
        }
    }

    /// OP.GG 快照键 / 黄金里的写法
    pub fn as_str(self) -> &'static str {
        match self {
            OpggMode::Ranked => "ranked",
            OpggMode::Aram => "aram",
        }
    }
}

/// 拼提示词所需的外部数据（编排层一次取齐；拿不到的项缺省，对应段落按 TS 规则降级）
///
/// - `names`: 英雄 id → 中文名（缺省 / 空名退回 `英雄<id>`）
/// - `metas`: 英雄 id → OP.GG 元数据（TS `getChampionMeta(mode, id)`，不指定分路）
/// - `counters`: 英雄 id → 对线克制（仅 ranked 有）
/// - `patch_notes`: 英雄 id → 本版本改动
/// - `note_briefs`: puuid → 备注速览；隐私开关关闭或选人分支为 `None`
#[derive(Debug, Clone, Default)]
pub struct PromptData {
    pub names: HashMap<i64, String>,
    pub metas: HashMap<i32, ChampionMeta>,
    pub counters: HashMap<i32, Vec<LaneCounter>>,
    pub patch_notes: HashMap<i32, ChampionPatchNote>,
    pub note_briefs: Option<HashMap<String, String>>,
}

/// JSON 字符串字面量（转义规则与 `JSON.stringify` 一致）
// TODO(3c-1 Task 3): 局内提示词接入后移除
#[allow(dead_code)]
pub(crate) fn json_str(s: &str) -> String {
    serde_json::to_string(s).expect("字符串序列化不会失败")
}

/// JSON 数组（元素已是 JSON 片段）
// TODO(3c-1 Task 3): 局内提示词接入后移除
#[allow(dead_code)]
pub(crate) fn json_arr<I: IntoIterator<Item = String>>(items: I) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

/// 按插入顺序手写的 JSON 对象（`serde_json` 未开 `preserve_order`，`json!` 会按键排序；决定 8）
// TODO(3c-1 Task 3): 局内提示词接入后移除
#[allow(dead_code)]
pub(crate) struct JsObj {
    buf: String,
    empty: bool,
}

#[allow(dead_code)]
impl JsObj {
    /// 开一个空对象
    pub(crate) fn open() -> Self {
        JsObj {
            buf: String::from("{"),
            empty: true,
        }
    }

    fn key(&mut self, k: &str) {
        if !self.empty {
            self.buf.push(',');
        }
        self.empty = false;
        self.buf.push_str(&json_str(k));
        self.buf.push(':');
    }

    /// 字符串字段
    pub(crate) fn str(mut self, k: &str, v: &str) -> Self {
        self.key(k);
        self.buf.push_str(&json_str(v));
        self
    }

    /// 数字字段（JS `JSON.stringify` 的数字写法）
    pub(crate) fn num(mut self, k: &str, v: f64) -> Self {
        self.key(k);
        self.buf.push_str(&js_num_string(v));
        self
    }

    /// 布尔字段
    pub(crate) fn bool(mut self, k: &str, v: bool) -> Self {
        self.key(k);
        self.buf.push_str(if v { "true" } else { "false" });
        self
    }

    /// 已序列化的 JSON 片段
    pub(crate) fn raw(mut self, k: &str, json: &str) -> Self {
        self.key(k);
        self.buf.push_str(json);
        self
    }

    /// 收尾
    pub(crate) fn end(mut self) -> String {
        self.buf.push('}');
        self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opgg_mode_follows_queue_id_like_gaming_vue() {
        assert_eq!(OpggMode::from_queue_id(450), OpggMode::Aram);
        assert_eq!(OpggMode::from_queue_id(420), OpggMode::Ranked);
        assert_eq!(OpggMode::from_queue_id(1700), OpggMode::Ranked);
        assert_eq!(OpggMode::Aram.as_str(), "aram");
        assert_eq!(OpggMode::Ranked.as_str(), "ranked");
    }

    #[test]
    fn js_obj_keeps_insertion_order_and_json_stringify_escaping() {
        let s = JsObj::open()
            .str("z", "说\"稳\"\\\n\u{1}")
            .num("a", 60.0)
            .num("f", 0.5)
            .num("neg0", -0.0)
            .bool("b", true)
            .raw("arr", &json_arr(vec!["1".to_string(), "{}".to_string()]))
            .end();
        assert_eq!(
            s,
            r#"{"z":"说\"稳\"\\\n\u0001","a":60,"f":0.5,"neg0":0,"b":true,"arr":[1,{}]}"#
        );
        assert_eq!(JsObj::open().end(), "{}");
        assert_eq!(json_arr(Vec::<String>::new()), "[]");
    }
}
