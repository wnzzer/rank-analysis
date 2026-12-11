//! # 局内 / 选人提示词对拍（3c-1）
//!
//! 输入由 [`synthetic_inputs`] 在 Rust 侧构造（`SessionData` 即前端实际收到的序列化形状），
//! `examples/ai_game_parity -- --emit-inputs` 写出；TS 生成器 `scripts/parity/aiGameGolden.eval.ts`
//! 走生产入口生成黄金。TS 提示词删除后生成器随之删除，黄金冻结为回归基线（计划决定 12）。
//! 比对没有登记表、没有容差：系统 / 用户提示词逐字节，模型场景参数逐字段。只有合成数据。

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use futures::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::prompt::OpggMode;
use super::synthetic::{
    champ_select, counter, game, meet, meta, patch, player, pre_group, session, set_recent,
    set_tier, tag,
};
use super::{run_game_ai, Branch, GameAiEvent, GameBackend};
use crate::ai_review::parity::{first_json_diff, first_text_diff};
use crate::ai_review::prompt::profile::note_briefs;
use crate::command::ai::{AiError, CancelSignal, ChatTarget, Provider};
use crate::command::session::{SessionData, SessionSummoner};
use crate::fandom::patch_notes::{ChampionPatchNote, ChangeDirection};
use crate::opgg::data::{ChampionMeta, LaneCounter};

/// 黄金格式版本（与生成器 `VERSION` 同步）
pub const GOLDEN_VERSION: u64 = 1;
/// 黄金类别
pub const GOLDEN_KIND: &str = "ai-game-prompt";
/// 两边的 `resolveModel` 假实现都返回它，流式请求必须用它
pub const PARITY_MODEL: &str = "model-under-test";
/// 两个模板共同的开头与结尾（防截断）
const PROMPT_HEAD: &str = "你是LOL资深分析师";
const PROMPT_TAIL: &str = "只用给定数据里的数字，缺数据就说\"数据不足\"而不是编。";

/// 一份合成输入的外部数据（TS 生成器按同名字段 mock）
///
/// - `notes`: 配置 `playerNotes` 的形状（puuid → `{ note, label, deleted?, updatedAt }`）；`null` 为无备注
/// - `use_notes`: 配置 `aiUsePlayerNotes` 的值；`None` 为键不存在（视为开）
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct FixtureIo {
    pub champion_names: BTreeMap<i64, String>,
    pub metas: BTreeMap<i32, ChampionMeta>,
    pub counters: BTreeMap<i32, Vec<LaneCounter>>,
    pub patch_notes: BTreeMap<i32, ChampionPatchNote>,
    #[serde(default)]
    pub notes: Value,
    pub use_notes: Option<bool>,
}

/// 用 [`FixtureIo`] 回答全部 IO 的后端；记录模型参数与流式请求
pub struct FixtureBackend {
    session: SessionData,
    io: FixtureIo,
    /// (scene, fallback, sceneOnly)
    pub model_calls: Mutex<Vec<(String, String, bool)>>,
    /// (模型, 系统提示词, 用户提示词)
    pub streams: Mutex<Vec<(String, String, String)>>,
}

impl FixtureBackend {
    pub fn new(session: SessionData, io: FixtureIo) -> Self {
        FixtureBackend {
            session,
            io,
            model_calls: Mutex::new(Vec::new()),
            streams: Mutex::new(Vec::new()),
        }
    }
}

impl GameBackend for FixtureBackend {
    fn session<'a>(&'a self) -> BoxFuture<'a, Option<SessionData>> {
        Box::pin(async move { Some(self.session.clone()) })
    }
    fn champion_names(&self) -> HashMap<i64, String> {
        self.io
            .champion_names
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect()
    }
    fn champion_meta<'a>(
        &'a self,
        _mode: OpggMode,
        champion_id: i32,
    ) -> BoxFuture<'a, Option<ChampionMeta>> {
        Box::pin(async move { self.io.metas.get(&champion_id).cloned() })
    }
    fn lane_counters<'a>(
        &'a self,
        _mode: OpggMode,
        ids: &'a [i32],
    ) -> BoxFuture<'a, HashMap<i32, Vec<LaneCounter>>> {
        Box::pin(async move {
            ids.iter()
                .filter_map(|id| self.io.counters.get(id).map(|v| (*id, v.clone())))
                .collect()
        })
    }
    fn patch_note<'a>(&'a self, champion_id: i32) -> BoxFuture<'a, Option<ChampionPatchNote>> {
        Box::pin(async move { self.io.patch_notes.get(&champion_id).cloned() })
    }
    fn note_briefs<'a>(&'a self) -> BoxFuture<'a, Option<HashMap<String, String>>> {
        // 同生产：开关 `!== false` 视为开；备注走 3b-1 的 note_briefs（决定 4）
        Box::pin(async move {
            if self.io.use_notes == Some(false) {
                None
            } else {
                Some(note_briefs(&self.io.notes))
            }
        })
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
    fn stream<'a>(
        &'a self,
        target: &'a ChatTarget,
        system: &'a str,
        user: &'a str,
        _cancel: &'a CancelSignal,
        on_chunk: &'a mut (dyn FnMut(&str) + Send),
    ) -> BoxFuture<'a, Result<String, AiError>> {
        self.streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((target.model.clone(), system.to_string(), user.to_string()));
        Box::pin(async move {
            on_chunk("ok");
            Ok("ok".to_string())
        })
    }
    fn abort_stream(&self, _request_id: &str) {}
}

/// 一份合成输入
pub struct SyntheticInput {
    pub name: &'static str,
    pub session: SessionData,
    pub io: FixtureIo,
}

impl SyntheticInput {
    /// 写给 TS 生成器的 `<name>.input.json`
    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "session": self.session, "io": self.io })
    }
}

// ── 合成数据（412 故意不在名表 → 英雄412；99 空名 → 英雄99）──

fn all_names() -> BTreeMap<i64, String> {
    [
        (1, "安妮"),
        (7, "乐芙兰"),
        (21, "赏金猎人"),
        (55, "卡特琳娜"),
        (64, "李青"),
        (99, ""),
        (103, "阿狸"),
        (157, "疾风剑豪"),
        (238, "劫"),
        (266, "剑魔"),
    ]
    .into_iter()
    .map(|(k, v)| (k, v.to_string()))
    .collect()
}

fn ranked_notes() -> Value {
    json!({
        "syn-p1": { "note": "  上局很稳，值得信赖  ", "label": "friendly", "updatedAt": 1 },
        "syn-p2": { "note": "已删除", "label": "careful", "deleted": true, "updatedAt": 1 },
        "syn-p3": { "note": "这是一条很长的合成备注".repeat(6), "label": "blacklist", "updatedAt": 1 },
        "syn-e1": { "note": "", "label": "careful", "updatedAt": 1 },
        "syn-e2": { "note": "未知色档", "label": "weird", "updatedAt": 1 }
    })
}

fn ranked_io() -> FixtureIo {
    FixtureIo {
        champion_names: all_names(),
        metas: BTreeMap::from([
            (157, meta(157, "MIDDLE", 4, 0.48)),
            (238, meta(238, "JUNGLE", 1, 0.532)),
            (55, meta(55, "MIDDLE", 0, 0.0)),
            (103, meta(103, "MIDDLE", 2, 0.505)),
            (21, meta(21, "BOTTOM", 3, 0.497)),
        ]),
        counters: BTreeMap::from([
            (
                157,
                vec![
                    counter(103, "MIDDLE", 0.45, 1200),
                    counter(103, "MIDDLE", 0.40, 800),
                ],
            ),
            (103, vec![counter(157, "MIDDLE", 0.47, 1500)]),
            (238, vec![counter(64, "JUNGLE", 0.42, 900)]),
            (64, vec![counter(238, "JUNGLE", 0.55, 700)]),
            (
                55,
                vec![
                    counter(21, "TOP", 0.6, 200),
                    counter(412, "TOP", 0.3, 100),
                    counter(64, "TOP", 0.52, 50),
                ],
            ),
            (21, vec![counter(55, "BOTTOM", 0.38, 300)]),
        ]),
        patch_notes: BTreeMap::from([
            (157, patch(ChangeDirection::Nerf, &["Q 冷却 4→5"])),
            (
                103,
                patch(
                    ChangeDirection::Buff,
                    &[
                        "W - 妖异狐火",
                        "冷却时间：9秒 → 8秒",
                        "条3",
                        "条4",
                        "条5",
                        "条6",
                        "条7",
                        "条8",
                        "条9",
                        "条10",
                    ],
                ),
            ),
            (412, patch(ChangeDirection::Adjusted, &["被动调整"])),
        ]),
        notes: ranked_notes(),
        use_notes: None,
    }
}

fn no_intel_io() -> FixtureIo {
    FixtureIo {
        metas: BTreeMap::new(),
        counters: BTreeMap::new(),
        patch_notes: BTreeMap::new(),
        ..ranked_io()
    }
}

fn aram_io() -> FixtureIo {
    FixtureIo {
        metas: BTreeMap::from([(238, meta(238, "", 2, 0.51)), (55, meta(55, "", 0, 0.47))]),
        // aram 不取克制：这里放数据也不该出现在提示词里
        counters: BTreeMap::from([(238, vec![counter(103, "", 0.4, 500)])]),
        patch_notes: BTreeMap::from([(99, patch(ChangeDirection::Buff, &["E 伤害 60→70"]))]),
        ..ranked_io()
    }
}

fn ranked_my_team() -> Vec<SessionSummoner> {
    let mut p1 = player("合成甲", "syn-p1", 103);
    p1.assigned_position = "MIDDLE".into();
    set_tier(&mut p1, "钻石IV");
    p1.summoner.summoner_level = 210;
    set_recent(&mut p1, 6, 4, 3.456, (7.25, 3.05, 8.95), 63, 28);
    p1.user_tag.tag = vec![
        tag(true, "连胜", "近期 5 连胜"),
        tag(false, "送分", "说\"稳\"\\但死亡偏多"),
    ];
    // 11 局：测 slice(0, 10)、并列按 id 升序、top 5 截断、非本局英雄
    p1.match_history.games.games = vec![
        game(238, true, (12, 3, 5), 31000, 14000, "单双排位"),
        game(103, true, (10, 2, 8), 25000, 13000, "单双排位"),
        game(238, false, (1, 7, 2), 12000, 7000, "单双排位"),
        game(103, false, (3, 5, 4), 19000, 9800, "灵活排位"),
        game(64, true, (2, 0, 15), 9000, 8000, "单双排位"),
        game(55, true, (9, 4, 6), 22000, 11000, "单双排位"),
        game(7, false, (4, 6, 3), 15000, 9000, "单双排位"),
        game(266, true, (6, 3, 7), 20000, 12000, "单双排位"),
        game(99, true, (5, 5, 5), 18000, 10000, "极地大乱斗"),
        game(1, false, (0, 4, 1), 5000, 5000, "单双排位"),
        game(103, true, (8, 1, 9), 27000, 13500, "单双排位"),
    ];
    let mut p2 = player("合成乙", "syn-p2", 64);
    p2.assigned_position = "JUNGLE".into();
    pre_group(&mut p2, "组A");
    set_recent(&mut p2, 5, 0, 0.0, (0.0, 0.0, 0.0), 0, 0);
    let mut p3 = player("合成丙", "syn-p3", 21);
    p3.assigned_position = "BOTTOM".into();
    pre_group(&mut p3, "组A");
    set_tier(&mut p3, "铂金II");
    set_recent(&mut p3, 3, 7, 1.2, (2.0, 6.5, 5.75), 40, 19);
    p3.match_history.games.games = vec![game(21, false, (2, 6, 5), 14000, 9000, "单双排位")];
    let p4 = player("", "syn-p4", 0);
    let mut p5 = player("合成戊", "syn-p5", 412);
    p5.assigned_position = "UTILITY".into();
    pre_group(&mut p5, "组C");
    vec![p1, p2, p3, p4, p5]
}

fn ranked_enemy_team() -> Vec<SessionSummoner> {
    let mut e1 = player("敌方一", "syn-e1", 157);
    e1.assigned_position = "MIDDLE".into();
    e1.meet_games = vec![meet(true, true), meet(false, false), meet(false, true)];
    set_tier(&mut e1, "大师");
    set_recent(&mut e1, 12, 3, 5.5, (9.1, 2.2, 7.3), 70, 33);
    let mut e2 = player("敌方二", "syn-e2", 238);
    e2.assigned_position = "JUNGLE".into();
    pre_group(&mut e2, "组B");
    let mut e3 = player("敌方三", "syn-e3", 55);
    e3.assigned_position = "TOP".into();
    pre_group(&mut e3, "组B");
    e3.meet_games = vec![meet(false, false)];
    let e4 = player("敌方四", "syn-e4", 0);
    let mut e5 = player("敌方五", "syn-e5", 266);
    e5.assigned_position = "UTILITY".into();
    vec![e1, e2, e3, e4, e5]
}

fn ranked_session(phase: &str, type_cn: &str) -> SessionData {
    session(
        phase,
        420,
        type_cn,
        "CLASSIC",
        1,
        vec![(1, ranked_my_team()), (2, ranked_enemy_team())],
    )
}

fn unrevealed_enemies() -> Vec<SessionSummoner> {
    vec![
        player("敌方甲", "syn-u1", 0),
        player("敌方乙", "syn-u2", 0),
        player("敌方丙", "syn-u3", 0),
    ]
}

fn solo_team() -> Vec<SessionSummoner> {
    let mut a = player("独行甲", "syn-s1", 103);
    a.assigned_position = "TOP".into();
    vec![a, player("独行乙", "syn-s2", 0)]
}

fn aram_session() -> SessionData {
    let mut a = player("大乱斗甲", "syn-r1", 103);
    set_recent(&mut a, 2, 3, 2.1, (6.0, 7.0, 15.0), 70, 25);
    session(
        "InProgress",
        450,
        "极地大乱斗",
        "ARAM",
        1,
        vec![
            (1, vec![a, player("大乱斗乙", "syn-r2", 64)]),
            (
                2,
                vec![
                    player("大乱斗丙", "syn-r3", 238),
                    player("大乱斗丁", "syn-r4", 55),
                    player("大乱斗戊", "syn-r5", 99),
                ],
            ),
        ],
    )
}

fn cherry_session() -> SessionData {
    let mk = |name: &str, puuid: &str, champ: i32| {
        let mut p = player(name, puuid, champ);
        set_recent(&mut p, 4, 2, 2.5, (5.0, 3.0, 6.0), 50, 50);
        p
    };
    let mut a = mk("斗魂甲", "syn-c1", 103);
    a.meet_games = vec![meet(true, true)];
    session(
        "InProgress",
        1700,
        "斗魂竞技场",
        "CHERRY",
        3,
        vec![
            (
                1,
                vec![mk("斗魂一", "syn-a1", 157), mk("斗魂二", "syn-a2", 0)],
            ),
            (
                2,
                vec![mk("斗魂三", "syn-a3", 238), mk("斗魂四", "syn-a4", 55)],
            ),
            (3, vec![a, mk("斗魂乙", "syn-c2", 64)]),
            (
                4,
                vec![mk("斗魂五", "syn-a5", 266), mk("斗魂六", "syn-a6", 1)],
            ),
        ],
    )
}

fn cs_player(name: &str, puuid: &str, champ: i32, pick: &str, pos: &str) -> SessionSummoner {
    let mut p = player(name, puuid, champ);
    p.pick_state = pick.into();
    p.assigned_position = pos.into();
    p
}

fn cs_enemy(champ: i32, pick: &str) -> SessionSummoner {
    let mut p = player("", "", champ);
    p.summoner.tag_line.clear();
    p.summoner.summoner_level = 0;
    p.pick_state = pick.into();
    p
}

fn cs_my_team(all_locked: bool) -> Vec<SessionSummoner> {
    let mut p1 = cs_player("合成甲", "syn-p1", 103, "locked", "middle");
    set_tier(&mut p1, "钻石IV");
    set_recent(&mut p1, 6, 4, 3.2, (6.0, 2.5, 7.0), 60, 30);
    p1.match_history.games.games = vec![
        game(103, true, (10, 2, 8), 25000, 13000, "单双排位"),
        game(238, false, (3, 6, 4), 15000, 9000, "单双排位"),
        game(7, true, (8, 3, 6), 21000, 12000, "单双排位"),
        game(64, true, (2, 1, 12), 8000, 8000, "单双排位"),
    ];
    let p2 = cs_player(
        "合成乙",
        "syn-p2",
        55,
        if all_locked { "locked" } else { "intent" },
        "jungle",
    );
    let p3 = if all_locked {
        cs_player("合成丙", "syn-p3", 21, "locked", "bottom")
    } else {
        cs_player("合成丙", "syn-p3", 0, "none", "bottom")
    };
    let p4 = cs_player("合成丁", "syn-p4", 412, "locked", "utility");
    let mut p5 = cs_player("", "syn-p5", 64, "locked", "top");
    set_recent(&mut p5, 5, 0, 4.0, (0.0, 0.0, 0.0), 0, 0);
    vec![p1, p2, p3, p4, p5]
}

fn cs_enemies() -> Vec<SessionSummoner> {
    vec![
        cs_enemy(238, "locked"),
        cs_enemy(0, "none"),
        cs_enemy(157, "locked"),
        cs_enemy(0, "picking"),
        cs_enemy(0, "none"),
    ]
}

fn cs(
    stage: &str,
    my_bans: &[i32],
    their_bans: &[i32],
    my: Vec<SessionSummoner>,
    enemies: Option<Vec<SessionSummoner>>,
) -> SessionData {
    let mut teams = vec![(1, my)];
    if let Some(e) = enemies {
        teams.push((2, e));
    }
    let mut s = session("ChampSelect", 420, "单双排位", "CLASSIC", 1, teams);
    s.champ_select = Some(champ_select(stage, my_bans, their_bans));
    s
}

fn aram_cs_session() -> SessionData {
    let mut s = session(
        "ChampSelect",
        450,
        "极地大乱斗",
        "ARAM",
        1,
        vec![(
            1,
            vec![
                cs_player("大乱斗甲", "syn-r1", 103, "locked", ""),
                cs_player("大乱斗乙", "syn-r2", 99, "locked", ""),
            ],
        )],
    );
    s.champ_select = Some(champ_select("", &[], &[]));
    s
}

fn no_view_session() -> SessionData {
    session(
        "ChampSelect",
        420,
        "单双排位",
        "CLASSIC",
        1,
        vec![
            (1, vec![]),
            (2, vec![cs_enemy(238, "locked"), cs_enemy(157, "locked")]),
        ],
    )
}

/// 全部合成输入：局内 9 份、选人 7 份（覆盖规格验收 1 的矩阵）
pub fn synthetic_inputs() -> Vec<SyntheticInput> {
    let unpicked = vec![
        cs_player("合成甲", "syn-p1", 0, "none", "middle"),
        cs_player("合成乙", "syn-p2", 0, "none", "jungle"),
    ];
    let cs_notes_io = FixtureIo {
        use_notes: Some(true),
        patch_notes: BTreeMap::from([
            (
                238,
                patch(
                    ChangeDirection::Adjusted,
                    &[
                        "条1", "条2", "条3", "条4", "条5", "条6", "条7", "条8", "条9", "条10",
                    ],
                ),
            ),
            (103, patch(ChangeDirection::Buff, &["W - 妖异狐火"])),
        ]),
        ..no_intel_io()
    };
    vec![
        SyntheticInput {
            name: "ig-ranked-full",
            session: ranked_session("InProgress", "单双排位"),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "ig-ranked-notes-off",
            session: ranked_session("InProgress", "单双排位"),
            io: FixtureIo {
                use_notes: Some(false),
                ..ranked_io()
            },
        },
        SyntheticInput {
            name: "ig-ranked-notes-on-empty",
            session: ranked_session("InProgress", "单双排位"),
            io: FixtureIo {
                use_notes: Some(true),
                notes: Value::Null,
                ..ranked_io()
            },
        },
        SyntheticInput {
            name: "ig-ranked-no-intel",
            session: ranked_session("InProgress", "单双排位"),
            io: no_intel_io(),
        },
        SyntheticInput {
            name: "ig-enemy-unrevealed",
            session: session(
                "InProgress",
                420,
                "单双排位",
                "CLASSIC",
                1,
                vec![(1, ranked_my_team()), (2, unrevealed_enemies())],
            ),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "ig-no-enemy-team",
            session: session(
                "InProgress",
                440,
                "灵活排位",
                "CLASSIC",
                1,
                vec![(1, solo_team())],
            ),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "ig-aram",
            session: aram_session(),
            io: aram_io(),
        },
        SyntheticInput {
            name: "ig-cherry",
            session: cherry_session(),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "ig-end-of-game-unknown-type",
            session: ranked_session("EndOfGame", ""),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "cs-picking",
            session: cs(
                "picking",
                &[64],
                &[55, 7],
                cs_my_team(false),
                Some(cs_enemies()),
            ),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "cs-all-locked",
            session: cs(
                "picking",
                &[64],
                &[55],
                cs_my_team(true),
                Some(cs_enemies()),
            ),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "cs-finalization",
            session: cs(
                "finalization",
                &[],
                &[238],
                cs_my_team(false),
                Some(cs_enemies()),
            ),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "cs-planning-hidden",
            session: cs(
                "planning",
                &[],
                &[],
                unpicked,
                Some(vec![cs_enemy(0, "none"); 5]),
            ),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "cs-aram-no-enemy",
            session: aram_cs_session(),
            io: aram_io(),
        },
        SyntheticInput {
            name: "cs-no-view-no-my",
            session: no_view_session(),
            io: ranked_io(),
        },
        SyntheticInput {
            name: "cs-notes-no-intel",
            session: cs("banning", &[1], &[], cs_my_team(false), Some(cs_enemies())),
            io: cs_notes_io,
        },
    ]
}

// ── 比对 ──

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

fn parse<T: DeserializeOwned>(v: &Value, what: &str) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| format!("{what} 解析失败（{:?}）", e.classify()))
}

/// 比一份黄金：结构残缺返回 `Err`；内容差异返回非空列表（空 = 一致）
///
/// 用 `futures::executor::block_on` 跑编排（`FixtureBackend` 全是立即就绪的 future），
/// 不要在 tokio 运行时里调用。
pub fn check_golden(g: &Value) -> Result<Vec<String>, String> {
    if g.get("version").and_then(Value::as_u64) != Some(GOLDEN_VERSION) {
        return Err("version 不符".to_string());
    }
    if g.get("kind").and_then(Value::as_str) != Some(GOLDEN_KIND) {
        return Err("kind 不符".to_string());
    }
    req_nonempty(g, "name", "golden")?;
    let input = field(g, "input", "golden")?;
    let session: SessionData = parse(field(input, "session", "input")?, "input.session")?;
    let io: FixtureIo = parse(field(input, "io", "input")?, "input.io")?;
    let expected = field(g, "expected", "golden")?;
    let branch = req_nonempty(expected, "branch", "expected")?;
    let opgg_mode = req_nonempty(expected, "opggMode", "expected")?;
    let call = field(expected, "modelCall", "expected")?;
    let scene = req_nonempty(call, "scene", "expected.modelCall")?;
    let fallback = req_nonempty(call, "fallback", "expected.modelCall")?;
    let scene_only = field(call, "sceneOnly", "expected.modelCall")?
        .as_bool()
        .ok_or_else(|| "expected.modelCall.sceneOnly 不是布尔".to_string())?;
    let system = req_nonempty(expected, "system", "expected")?;
    let user = req_nonempty(expected, "user", "expected")?;
    if !user.starts_with(PROMPT_HEAD) {
        return Err("expected.user 开头不完整".to_string());
    }
    if !user.ends_with(PROMPT_TAIL) {
        return Err("expected.user 被截断".to_string());
    }

    let backend = FixtureBackend::new(session.clone(), io);
    let mut events: Vec<GameAiEvent> = Vec::new();
    let mut emit = |e: GameAiEvent| {
        events.push(e);
        true
    };
    futures::executor::block_on(run_game_ai(
        "parity",
        &backend,
        &CancelSignal::never(),
        &mut emit,
    ));

    let mut diffs = Vec::new();
    let kinds: Vec<&str> = events.iter().map(GameAiEvent::kind).collect();
    if kinds != ["content", "done"] {
        diffs.push(format!("事件序列 {kinds:?}"));
    }
    let rust_branch = Branch::of(&session).scene();
    if branch != rust_branch {
        diffs.push(format!("branch：黄金 {branch}，Rust {rust_branch}"));
    }
    let rust_mode = OpggMode::from_queue_id(session.queue_id).as_str();
    if opgg_mode != rust_mode {
        diffs.push(format!("opggMode：黄金 {opgg_mode}，Rust {rust_mode}"));
    }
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
    let streams = backend
        .streams
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match streams.as_slice() {
        [(model, sys, usr)] => {
            if model != PARITY_MODEL {
                diffs.push("流式请求的模型不是场景解析结果".to_string());
            }
            if let Some(d) = first_text_diff(system, sys) {
                diffs.push(format!("system {d}"));
            }
            if let Some(d) = first_text_diff(user, usr) {
                diffs.push(format!("user {d}"));
            }
        }
        _ => diffs.push(format!("流式请求 {} 次", streams.len())),
    }
    Ok(diffs)
}

/// 黄金集合与 `synthetic_inputs()` 的一致性：份数、名字集合（缺 / 多）、`name` 字段与文件名、`input` 逐字段
///
/// 入参为 (文件名去掉 `.golden.json`, 黄金)；返回问题列表（空 = 一致）。
/// 单测与对拍 CLI 共用，避免两边检查漂移。名字都是合成用例名，可以直接打印。
pub fn check_golden_set(goldens: &[(String, Value)]) -> Vec<String> {
    use std::collections::BTreeSet;
    let inputs = synthetic_inputs();
    let want: BTreeSet<&str> = inputs.iter().map(|i| i.name).collect();
    let have: BTreeSet<&str> = goldens.iter().map(|(n, _)| n.as_str()).collect();
    let mut issues = Vec::new();
    if goldens.len() != inputs.len() {
        issues.push(format!("黄金份数 {}，应为 {}", goldens.len(), inputs.len()));
    }
    for n in want.difference(&have) {
        issues.push(format!("缺黄金 {n}"));
    }
    for n in have.difference(&want) {
        issues.push(format!("多出黄金 {n}"));
    }
    for inp in &inputs {
        let Some((_, g)) = goldens.iter().find(|(n, _)| n == inp.name) else {
            continue;
        };
        if g.get("name").and_then(Value::as_str) != Some(inp.name) {
            issues.push(format!("{} 的 name 字段与文件名不符", inp.name));
        }
        let want_input = json!({ "session": inp.session, "io": inp.io });
        let got = g.get("input").unwrap_or(&Value::Null);
        if first_json_diff("input", &want_input, got).is_some() {
            issues.push(format!(
                "{} 的输入与当前合成输入不一致：改了合成数据就必须重跑生成器",
                inp.name
            ));
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ai-game");

    /// 黄金必须覆盖的提示词片段（规格验收 1 的矩阵）
    const MARKERS: &[&str] = &[
        "\"userNote\":\"[友好] 上局很稳，值得信赖\"",
        "\"userNote\":\"[小心]\"",
        "\"userNote\":\"[一般] 未知色档\"",
        "\"userNote\":\"[拉黑] 这是一条很长的合成备注",
        "【敌方英雄版本情报】",
        "敌方英雄信息暂未获取。",
        "双方英雄本版本均无官方改动。",
        "条8…",
        "本模式选人期敌方不可见",
        "敌方 5 人均未亮出英雄，暂无情报。",
        "- 其余 3 人未亮出",
        "当前所有选择已锁定",
        "选人尚未结束",
        "（我方数据暂未到位）",
        "## 关键威胁",
        "## 关键对线",
        "【队伍 3（我方）数据】",
        "本局为 4 队混战（斗魂竞技场）",
        "模式：未知",
        "阶段：确认",
        "阶段：预选",
        "阶段：禁用",
        "阶段：未知",
        "我方禁用：无",
        "（未锁定）",
        "本局：未选",
        "怕我方",
        "克制我方",
        "｜本局分路中单",
        "｜主分路打野（推测）",
        "英雄412",
        "英雄99",
        "未检测到预组队。",
        "本局没有遇见过的玩家。",
        "我方：组A（合成乙、合成丙）",
        "敌方敌方一：遇见过 3 次（同队 1，对阵 2）",
        "\"currentLane\":\"\"",
        // 胜率修复：只赢不输 → 100（近期 5 胜 0 负）
        "\"winRate\":100",
        "说\\\"稳\\\"\\\\但死亡偏多",
    ];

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
                (name.clone(), load(&name))
            })
            .collect()
    }

    fn assert_rejected(g: &Value, what: &str) {
        match check_golden(g) {
            Err(_) => {}
            Ok(d) => assert!(!d.is_empty(), "{what} 应被拒收"),
        }
    }

    #[test]
    fn synthetic_inputs_survive_json_roundtrip() {
        for inp in synthetic_inputs() {
            let v = serde_json::to_value(&inp.session).unwrap();
            let back: SessionData = serde_json::from_value(v.clone()).unwrap();
            assert!(
                first_json_diff("session", &v, &serde_json::to_value(&back).unwrap()).is_none(),
                "{}",
                inp.name
            );
            let io = serde_json::to_value(&inp.io).unwrap();
            let back: FixtureIo = serde_json::from_value(io.clone()).unwrap();
            assert!(
                first_json_diff("io", &io, &serde_json::to_value(&back).unwrap()).is_none(),
                "{}",
                inp.name
            );
        }
    }

    #[test]
    fn synthetic_inputs_are_unique_and_cover_both_branches() {
        let inputs = synthetic_inputs();
        let names: HashSet<&str> = inputs.iter().map(|i| i.name).collect();
        assert_eq!(names.len(), inputs.len());
        let cs = inputs
            .iter()
            .filter(|i| Branch::of(&i.session) == Branch::ChampSelect)
            .count();
        assert_eq!((inputs.len() - cs, cs), (9, 7));
    }

    #[test]
    fn committed_goldens_match_rust() {
        let all = all_goldens();
        assert_eq!(all.len(), 16, "黄金份数");
        for (name, g) in &all {
            let d = check_golden(g).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(d.is_empty(), "{name}: {d:?}");
        }
    }

    #[test]
    fn committed_goldens_cover_every_synthetic_input() {
        let issues = check_golden_set(&all_goldens());
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn golden_set_check_reports_missing_and_extra() {
        let mut all = all_goldens();
        let (n, g) = all.pop().unwrap();
        let issues = check_golden_set(&all);
        assert!(
            issues.iter().any(|i| i == &format!("缺黄金 {n}")),
            "{issues:?}"
        );
        all.push(("zz-extra".to_string(), g));
        let issues = check_golden_set(&all);
        assert!(
            issues.iter().any(|i| i == "多出黄金 zz-extra"),
            "{issues:?}"
        );
    }

    #[test]
    fn committed_goldens_cover_the_case_matrix() {
        let users: Vec<String> = all_goldens()
            .iter()
            .map(|(_, g)| g["expected"]["user"].as_str().unwrap().to_string())
            .collect();
        for marker in MARKERS {
            assert!(
                users.iter().any(|u| u.contains(marker)),
                "黄金没覆盖：{marker}"
            );
        }
        // 用户修订：主位置未知时整段省略
        for u in &users {
            assert!(
                !u.contains("mainPosition") && !u.contains("主打位置") && !u.contains("主位置"),
                "主位置未知应省略"
            );
        }
        let off = load("ig-ranked-notes-off");
        assert!(!off["expected"]["user"]
            .as_str()
            .unwrap()
            .contains("\"userNote\""));
        let empty = load("ig-ranked-notes-on-empty");
        assert!(!empty["expected"]["user"]
            .as_str()
            .unwrap()
            .contains("\"userNote\""));
        let cs_notes = load("cs-notes-no-intel");
        assert!(
            !cs_notes["expected"]["user"]
                .as_str()
                .unwrap()
                .contains("userNote"),
            "选人分支不注入备注"
        );
        let aram = load("ig-aram");
        assert!(
            !aram["expected"]["user"]
                .as_str()
                .unwrap()
                .contains("怕我方"),
            "aram 不出克制提示"
        );
    }

    #[test]
    fn golden_rejects_hollow_or_partial() {
        let base = load("ig-ranked-full");
        assert!(check_golden(&base).unwrap().is_empty());

        for key in ["system", "user", "modelCall", "branch", "opggMode"] {
            let mut g = base.clone();
            g["expected"].as_object_mut().unwrap().remove(key);
            assert_rejected(&g, key);
        }
        for key in ["scene", "fallback", "sceneOnly"] {
            let mut g = base.clone();
            g["expected"]["modelCall"]
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert_rejected(&g, key);
        }
        for key in ["session", "io"] {
            let mut g = base.clone();
            g["input"].as_object_mut().unwrap().remove(key);
            assert_rejected(&g, key);
        }
        let mut g = base.clone();
        g.as_object_mut().unwrap().remove("expected");
        assert_rejected(&g, "expected 整段缺失");

        let mut g = base.clone();
        g["expected"]["user"] = json!("");
        assert_rejected(&g, "user 空");
        let mut g = base.clone();
        g["expected"]["system"] = json!("");
        assert_rejected(&g, "system 空");

        let mut g = base.clone();
        let u = g["expected"]["user"].as_str().unwrap().to_string();
        let cut: String = u.chars().take(u.chars().count() - 10).collect();
        g["expected"]["user"] = json!(cut);
        assert_rejected(&g, "user 截断");

        let mut g = base.clone();
        let u = g["expected"]["user"]
            .as_str()
            .unwrap()
            .replacen("我方", "敌方", 1);
        g["expected"]["user"] = json!(u);
        assert_rejected(&g, "user 中间改一处");

        let mut g = base.clone();
        g["expected"]["modelCall"]["scene"] = json!("matchCritique");
        assert_rejected(&g, "scene 改动");
        let mut g = base.clone();
        g["expected"]["modelCall"]["sceneOnly"] = json!(true);
        assert_rejected(&g, "sceneOnly 改动");
        let mut g = base.clone();
        g["expected"]["branch"] = json!("champSelect");
        assert_rejected(&g, "branch 改动");
        let mut g = base.clone();
        g["version"] = json!(2);
        assert_rejected(&g, "version");
        let mut g = base.clone();
        g["kind"] = json!("ai-review-prompt");
        assert_rejected(&g, "kind");
        let mut g = base.clone();
        g["name"] = json!("");
        assert_rejected(&g, "name 空");
    }
}
