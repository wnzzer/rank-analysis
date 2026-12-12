//! # 选人期阵容提示词（TS `prompts/champSelect.ts`）
//!
//! 我方：画像精简版（名字 / 段位 / 近期胜率 / KDA / 常用英雄 top3）；
//! 敌方：选人期只有英雄与 pickState，没有玩家身份，只靠 OP.GG 静态数据撑情报。
//!
//! TS 仅在存在分路数据时输出 `mainPosition`（`｜主打位置 X`）；Rust `Participant` 不携带分路，
//! 因此该片段整体省略。

use std::collections::HashMap;

use super::shared::{
    assigned_position_segment, champion_name, find_counter_hints, hints_text, metric_name_rule,
    patch_notes_block, position_segment, tier_label, win_rate_text, LANE_RULE_CHAMP_SELECT,
    PATCH_NOTES_SECTION_HEADER, RULE_NO_FABRICATED_MECHANICS, RULE_NO_ROLE_TAGS, RULE_SIDE_PREFIX,
    RULE_TOP_CHAMPS_NOT_CURRENT,
};
use super::team::extract_player_insight;
use super::{OpggMode, PromptData};
use crate::command::session::{SessionData, SessionSummoner};
use crate::match_analysis::js::js_num_string;

/// 会话级 stage → 中文（TS `STAGE_CN` + `stageLabel`）
fn stage_label(stage: Option<&str>) -> &'static str {
    match stage {
        Some("planning") => "预选",
        Some("banning") => "禁用",
        Some("picking") => "选人",
        Some("finalization") => "确认",
        _ => "未知",
    }
}

/// ban 列表 → 英雄名，空列表为「无」
fn ban_list_text(ids: &[i32], names: &HashMap<i64, String>) -> String {
    if ids.is_empty() {
        return "无".to_string();
    }
    ids.iter()
        .map(|id| champion_name(names, i64::from(*id)))
        .collect::<Vec<_>>()
        .join("、")
}

/// 我方一行（TS `myPlayerLine`）
fn my_player_line(p: &SessionSummoner, names: &HashMap<i64, String>) -> String {
    let insight = extract_player_insight(p, false, None, names);
    let champ_label = if p.champion_id > 0 {
        format!(
            "{}{}",
            champion_name(names, i64::from(p.champion_id)),
            if p.pick_state != "locked" {
                "（未锁定）"
            } else {
                ""
            }
        )
    } else {
        "未选".to_string()
    };
    let top = insight
        .top_champions
        .iter()
        .take(3)
        .map(|c| {
            format!(
                "{}({}%/{}场)",
                c.champion,
                js_num_string(c.win_rate),
                c.games
            )
        })
        .collect::<Vec<_>>()
        .join("、");
    let top = if top.is_empty() {
        "无近期数据".to_string()
    } else {
        top
    };
    // 该模式没有对局时 0% / 0.00 会被读成「很菜」，而常用列表来自全部历史，两者会打架
    let recent = if insight.wins + insight.losses == 0 {
        "近期该模式暂无对局".to_string()
    } else {
        format!(
            "近期胜率 {}% KDA {}",
            js_num_string(insight.win_rate),
            insight.kda
        )
    };
    format!(
        "- {}（{}）本局：{champ_label}{}｜{recent}｜常用：{top}",
        insight.name,
        insight.tier,
        assigned_position_segment(&p.assigned_position),
    )
}

/// 选人期阵容分析提示词（TS `buildChampSelectPrompt`）
///
/// # 参数
/// - `mode`: OP.GG 模式；只有 ranked 有分路克制数据，且决定「关键对线 / 关键威胁」
pub fn build_champ_select_prompt(
    session: &SessionData,
    mode: OpggMode,
    data: &PromptData,
) -> String {
    let my = session.my_subteam_id;
    let my_players: &[SessionSummoner] = session
        .subteams
        .iter()
        .find(|s| s.subteam_id == my)
        .map(|s| s.players.as_slice())
        .unwrap_or(&[]);
    let enemies: Vec<&SessionSummoner> = session
        .subteams
        .iter()
        .filter(|s| s.subteam_id != my)
        .flat_map(|s| s.players.iter())
        .collect();
    let my_ids: Vec<i32> = my_players
        .iter()
        .map(|p| p.champion_id)
        .filter(|id| *id > 0)
        .collect();
    let revealed: Vec<&SessionSummoner> = enemies
        .iter()
        .copied()
        .filter(|p| p.champion_id > 0)
        .collect();
    let hidden = enemies.len() - revealed.len();

    // 我方是否已全部锁定：已锁定的选人建议是幻觉重灾区
    let all_my_locked = !my_players.is_empty()
        && my_players
            .iter()
            .all(|p| p.champion_id > 0 && p.pick_state == "locked");
    let stage = session.champ_select.as_ref().map(|c| c.stage.as_str());
    let picks_settled = all_my_locked || stage == Some("finalization");
    let suggestion_discipline = if picks_settled {
        "当前所有选择已锁定：禁止给出任何选英雄/抢英雄/换英雄类建议，只允许给对局执行层面的建议（对线思路/资源决策/注意事项）"
    } else {
        "选人尚未结束，可以给选人建议，但只能针对我方尚未锁定的位置"
    };
    // 模板里的建议示例词必须与上面的纪律同频：锁定后再出现「选人」示例会诱导幻觉
    let suggestion_line = if picks_settled {
        "- 2-3 条面向对局执行的建议（对线思路/资源决策/团战注意事项）"
    } else {
        "- 2-3 条针对当前 BP 阶段可执行的建议（选人/克制/资源分配）"
    };

    let empty: Vec<i32> = Vec::new();
    let my_bans = session.champ_select.as_ref().map_or(&empty, |c| &c.my_bans);
    let their_bans = session
        .champ_select
        .as_ref()
        .map_or(&empty, |c| &c.their_bans);

    let my_block = if my_players.is_empty() {
        "（我方数据暂未到位）".to_string()
    } else {
        my_players
            .iter()
            .map(|p| my_player_line(p, &data.names))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let enemy_block = if enemies.is_empty() {
        // 大乱斗类随机英雄模式，选人期敌方队伍不可见
        "本模式选人期敌方不可见（随机英雄类模式，选人阶段无法获取敌方英雄信息）。".to_string()
    } else if revealed.is_empty() {
        format!("敌方 {} 人均未亮出英雄，暂无情报。", enemies.len())
    } else {
        let with_hints = mode == OpggMode::Ranked && !my_ids.is_empty();
        let mut lines: Vec<String> = revealed
            .iter()
            .map(|p| {
                let meta = data.metas.get(&p.champion_id);
                let hints = if with_hints {
                    find_counter_hints(p.champion_id, &my_ids, &data.counters)
                } else {
                    Vec::new()
                };
                format!(
                    "- {}{}｜{}/胜率{}{}",
                    champion_name(&data.names, i64::from(p.champion_id)),
                    position_segment(meta.map(|m| m.position.as_str())),
                    tier_label(meta.map(|m| m.tier)),
                    win_rate_text(meta),
                    hints_text(&hints, &data.names)
                )
            })
            .collect();
        if hidden > 0 {
            lines.push(format!("- 其余 {hidden} 人未亮出"));
        }
        lines.join("\n")
    };

    let lane_title = if mode == OpggMode::Ranked {
        "关键对线"
    } else {
        "关键威胁"
    };
    let entries: Vec<(&str, i32)> = my_players
        .iter()
        .filter(|p| p.champion_id > 0)
        .map(|p| ("我方", p.champion_id))
        .chain(revealed.iter().map(|p| ("敌方", p.champion_id)))
        .collect();
    let patch = patch_notes_block(&entries, &data.patch_notes, &data.names);
    let type_cn = if session.type_cn.is_empty() {
        "未知"
    } else {
        session.type_cn.as_str()
    };
    let stage = stage_label(stage);
    let my_bans = ban_list_text(my_bans, &data.names);
    let their_bans = ban_list_text(their_bans, &data.names);
    let metric = metric_name_rule("我方玩家\"常用\"括号里的胜率/场次");

    format!(
        r#"你是LOL资深分析师，现在是选人阶段，请基于以下信息给出速读分析：

【对局】
模式：{type_cn}
阶段：{stage}
我方禁用：{my_bans}
敌方禁用：{their_bans}

【我方】
{my_block}

【敌方情报】
{enemy_block}

{PATCH_NOTES_SECTION_HEADER}
{patch}

===== 分析纪律（硬规则，必须遵守）=====
- 敌方只有英雄没有玩家身份，禁止臆测敌方玩家的水平、段位或操作习惯。
- {RULE_TOP_CHAMPS_NOT_CURRENT}
- {RULE_NO_FABRICATED_MECHANICS}
- "补位"仅指位置状态（本局位置偏离主玩位置），不代表水平高低；禁止生造"XX流"之类的术语。
- {suggestion_discipline}
- {metric}
- {RULE_NO_ROLE_TAGS}
- {LANE_RULE_CHAMP_SELECT}
- {RULE_SIDE_PREFIX}

===== 输出要求 =====
给一份约 250 字的速读分析，严格按下面 markdown 模板，章节标题与顺序不可改：

## 阵容对比
{{一两句话点出双方阵容强弱/风格差异，基于上面给出的数据}}

## {lane_title}
{{结合敌方英雄的 T 级/胜率/克制关系与本版本改动，指出我方最该注意的点；信息不足就说"数据不足"}}

## 给我方的建议
{suggestion_line}

【语气】像懂哥开黑前的速读：简洁、戏谑、有梗；不辱骂、不地域黑、不人身攻击；
只用给定数据里的数字，缺数据就说"数据不足"而不是编。"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_game::synthetic::{
        champ_select, counter, meta, names, patch, player, session, set_recent, set_tier,
    };
    use crate::fandom::patch_notes::ChangeDirection;
    use std::collections::HashMap;

    /// TS makeMyPlayer
    fn my_player(
        name: &str,
        puuid: &str,
        champ: i32,
        pick: &str,
        tier: &str,
        pos: &str,
    ) -> SessionSummoner {
        let mut p = player(name, puuid, champ);
        p.summoner.summoner_level = 100;
        set_tier(&mut p, tier);
        set_recent(&mut p, 6, 4, 3.2, (0.0, 0.0, 0.0), 0, 0);
        p.pick_state = pick.to_string();
        p.assigned_position = pos.to_string();
        p
    }

    /// TS makeEnemyPlayer（puuid 空，只有 championId + pickState）
    fn enemy(champ: i32, pick: &str) -> SessionSummoner {
        let mut p = player("", "", champ);
        p.summoner.tag_line.clear();
        p.summoner.summoner_level = 0;
        p.pick_state = pick.to_string();
        p
    }

    /// TS makeSessionData；`enemies` 为 `None` 即没有敌方小队
    fn cs_session(enemies: Option<Vec<SessionSummoner>>) -> SessionData {
        let my = vec![
            my_player("我方甲", "p1", 103, "locked", "钻石IV", ""),
            my_player("我方乙", "p2", 0, "none", "铂金II", ""),
        ];
        let mut teams = vec![(1, my)];
        if let Some(e) = enemies {
            teams.push((2, e));
        }
        let mut s = session("ChampSelect", 420, "单双排位", "CLASSIC", 1, teams);
        s.champ_select = Some(champ_select("picking", &[64], &[55]));
        s
    }

    fn default_enemies() -> Option<Vec<SessionSummoner>> {
        Some(vec![enemy(238, "locked"), enemy(0, "none")])
    }

    fn cs_data() -> PromptData {
        PromptData {
            names: names(&[
                (103, "阿狸"),
                (238, "劫"),
                (64, "李青"),
                (55, "卡特琳娜"),
                (266, "剑魔"),
            ]),
            metas: HashMap::from([(238, meta(238, "JUNGLE", 1, 0.532))]),
            ..Default::default()
        }
    }

    fn build(s: &SessionData, d: &PromptData) -> String {
        build_champ_select_prompt(s, OpggMode::Ranked, d)
    }

    fn base() -> String {
        build(&cs_session(default_enemies()), &cs_data())
    }

    #[test]
    fn includes_mode_and_my_players_with_tiers() {
        let p = base();
        for s in ["单双排位", "我方甲", "钻石IV", "我方乙", "铂金II"] {
            assert!(p.contains(s), "{s}");
        }
    }

    #[test]
    fn includes_enemy_champion_and_tier() {
        let p = base();
        assert!(p.contains("劫"));
        assert!(p.contains("T1"));
    }

    #[test]
    fn includes_enemy_main_position_cn() {
        assert!(base().contains("主分路打野"));
    }

    #[test]
    fn includes_ban_names() {
        let p = base();
        assert!(p.contains("李青"));
        assert!(p.contains("卡特琳娜"));
    }

    #[test]
    fn includes_unrevealed_count() {
        assert!(base().contains("其余 1 人未亮出"));
    }

    #[test]
    fn includes_no_fabrication_rule() {
        assert!(base().contains("禁止编造"));
    }

    #[test]
    fn marks_unpicked_as_weixuan() {
        assert!(base().contains("未选"));
    }

    #[test]
    fn annotates_unlocked_pick() {
        let mut s = cs_session(default_enemies());
        s.subteams[0].players[1] = my_player("我方乙", "p2", 55, "picking", "铂金II", "");
        assert!(build(&s, &cs_data()).contains("卡特琳娜（未锁定）"));
    }

    #[test]
    fn renders_fear_hint_when_enemy_fears_my_champion() {
        // TS 用例直接 mock findCounterHints → [{266, 0.56}]；Rust 用真实计算构造同一提示
        let mut s = cs_session(default_enemies());
        s.subteams[0].players[1] = my_player("我方乙", "p2", 266, "locked", "铂金II", "");
        let mut d = cs_data();
        d.counters = HashMap::from([(238, vec![counter(266, "JUNGLE", 0.44, 100)])]);
        assert!(build(&s, &d).contains("怕我方剑魔（56%）"));
    }

    #[test]
    fn renders_counter_hint_when_enemy_counters_my_champion() {
        let mut s = cs_session(default_enemies());
        s.subteams[0].players[1] = my_player("我方乙", "p2", 266, "locked", "铂金II", "");
        let mut d = cs_data();
        d.counters = HashMap::from([(266, vec![counter(238, "TOP", 0.44, 100)])]);
        assert!(build(&s, &d).contains("克制我方剑魔（56%）"));
    }

    #[test]
    fn shows_invisible_enemy_when_subteam_absent() {
        let p = build_champ_select_prompt(&cs_session(None), OpggMode::Aram, &cs_data());
        assert!(p.contains("敌方不可见"));
    }

    #[test]
    fn forbids_pick_advice_when_all_my_locked() {
        let mut s = cs_session(default_enemies());
        s.subteams[0].players[1] = my_player("我方乙", "p2", 55, "locked", "铂金II", "");
        assert!(build(&s, &cs_data()).contains("禁止给出任何选英雄"));
    }

    #[test]
    fn allows_pick_advice_when_not_all_locked() {
        assert!(base().contains("尚未结束"));
    }

    #[test]
    fn forbids_pick_advice_in_finalization_even_if_pick_state_lags() {
        let mut s = cs_session(default_enemies());
        s.champ_select.as_mut().unwrap().stage = "finalization".to_string();
        assert!(build(&s, &cs_data()).contains("禁止给出任何选英雄"));
    }

    #[test]
    fn includes_metric_name_rule() {
        let p = base();
        assert!(p.contains("出场率"));
        assert!(p.contains("版本胜率"));
        assert!(p.contains("不是英雄的版本数据"));
    }

    #[test]
    fn includes_no_role_tag_rule() {
        let p = base();
        assert!(p.contains("禁止给英雄贴"));
        assert!(p.contains("主分路≠职能"));
    }

    #[test]
    fn includes_assigned_position_lowercase() {
        let mut s = cs_session(default_enemies());
        s.subteams[0].players[0] = my_player("我方甲", "p1", 103, "locked", "钻石IV", "middle");
        assert!(build(&s, &cs_data()).contains("本局分路中单"));
    }

    #[test]
    fn omits_assigned_position_when_absent() {
        let p = base();
        let line = p
            .lines()
            .find(|l| l.contains("我方甲"))
            .expect("我方甲那一行");
        assert!(!line.contains("本局分路"));
    }

    #[test]
    fn annotates_enemy_position_as_guess() {
        assert!(base().contains("主分路打野（推测）"));
    }

    #[test]
    fn shows_no_games_note_when_mode_has_no_games() {
        let mut s = cs_session(default_enemies());
        set_recent(
            &mut s.subteams[0].players[0],
            0,
            0,
            0.0,
            (0.0, 0.0, 0.0),
            0,
            0,
        );
        let p = build(&s, &cs_data());
        let line = p
            .lines()
            .find(|l| l.contains("我方甲"))
            .expect("我方甲那一行");
        assert!(line.contains("｜近期该模式暂无对局｜常用："));
        assert!(!line.contains("近期胜率 0%"));
    }

    #[test]
    fn keeps_win_rate_segment_when_games_exist() {
        let p = base();
        let line = p
            .lines()
            .find(|l| l.contains("我方甲"))
            .expect("我方甲那一行");
        assert!(line.contains("｜近期胜率 60% KDA 3.20｜常用："));
        assert!(!line.contains("暂无对局"));
    }

    #[test]
    fn includes_lane_consistency_rule() {
        assert!(base().contains("禁止同一英雄在不同章节出现不同分路"));
    }

    #[test]
    fn includes_side_prefix_rule() {
        assert!(base().contains("必须带\"我方/敌方\"前缀"));
    }

    #[test]
    fn lists_patch_notes_with_side_direction_and_lines() {
        let mut d = cs_data();
        d.patch_notes = HashMap::from([
            (
                238,
                patch(
                    ChangeDirection::Nerf,
                    &["Q - 影奥义！诸刃", "基础伤害：80 → 70"],
                ),
            ),
            (
                103,
                patch(
                    ChangeDirection::Buff,
                    &["W - 妖异狐火", "冷却时间：9秒 → 8秒"],
                ),
            ),
        ]);
        let p = build(&cs_session(default_enemies()), &d);
        assert!(p.contains("【本版本英雄改动】"));
        assert!(p.contains("敌方劫｜削弱：Q - 影奥义！诸刃；基础伤害：80 → 70"));
        assert!(p.contains("我方阿狸｜加强：W - 妖异狐火；冷却时间：9秒 → 8秒"));
    }

    #[test]
    fn omits_unchanged_champions_from_patch_section() {
        let mut d = cs_data();
        d.patch_notes = HashMap::from([(238, patch(ChangeDirection::Nerf, &["基础伤害下调"]))]);
        let p = build(&cs_session(default_enemies()), &d);
        let section = p
            .split("【本版本英雄改动】")
            .nth(1)
            .unwrap()
            .split("=====")
            .next()
            .unwrap();
        assert!(section.contains("敌方劫"));
        assert!(!section.contains("阿狸"));
    }

    #[test]
    fn shows_fixed_sentence_when_no_patch_notes() {
        assert!(base().contains("双方英雄本版本均无官方改动"));
    }

    #[test]
    fn truncates_patch_lines_over_eight() {
        let mut d = cs_data();
        d.patch_notes = HashMap::from([(
            238,
            patch(
                ChangeDirection::Adjusted,
                &[
                    "条1", "条2", "条3", "条4", "条5", "条6", "条7", "条8", "条9", "条10",
                ],
            ),
        )]);
        let p = build(&cs_session(default_enemies()), &d);
        assert!(p.contains("敌方劫｜调整：条1；条2；条3；条4；条5；条6；条7；条8…"));
        assert!(!p.contains("条9"));
    }

    #[test]
    fn includes_mechanics_exception_rule() {
        let p = base();
        assert!(p.contains("唯一例外"));
        assert!(p.contains("禁止改写或外推"));
    }

    #[test]
    fn omits_main_position_segment_when_unknown() {
        // 用户修订：TS 仅在有分路数据时输出「主打位置」，Rust 没有分路数据，恒省略
        assert!(!base().contains("主打位置"));
    }

    // ── 模板骨架（TS 测试未覆盖的字面结构，对拍之外的早期防线）──

    #[test]
    fn template_frame_matches_ts() {
        let p = base();
        assert!(p.starts_with("你是LOL资深分析师，现在是选人阶段，请基于以下信息给出速读分析：\n\n【对局】\n模式：单双排位\n阶段：选人\n我方禁用：李青\n敌方禁用：卡特琳娜\n\n【我方】\n- 我方甲（钻石IV）本局：阿狸｜近期胜率 60% KDA 3.20｜常用：无近期数据\n"));
        assert!(p.contains("\n【敌方情报】\n- 劫｜主分路打野（推测）｜T1/胜率53.2%\n- 其余 1 人未亮出\n\n【本版本英雄改动】"));
        assert!(p.contains("\n\n## 关键对线\n{结合敌方英雄"));
        assert!(p.ends_with("只用给定数据里的数字，缺数据就说\"数据不足\"而不是编。"));
        let no_view = {
            let mut s = cs_session(Some(vec![enemy(0, "none"), enemy(0, "none")]));
            s.champ_select = None;
            build_champ_select_prompt(&s, OpggMode::Aram, &cs_data())
        };
        assert!(no_view.contains("阶段：未知\n我方禁用：无\n敌方禁用：无\n"));
        assert!(no_view.contains("敌方 2 人均未亮出英雄，暂无情报。"));
        assert!(no_view.contains("## 关键威胁\n"));
    }
}
