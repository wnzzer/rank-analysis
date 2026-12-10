//! # Stage 2 单人复盘 prompt（TS `matchDetail/prompts/stage2-player.ts`）

use std::collections::HashSet;

use super::attribution::{
    label_str, position_str, render_score_block, verdict_json, Attribution, PLAIN_SCORE_RULES,
};
use super::fact_card::{identity, player_fact_card, team_fact_lines};
use super::overview::NO_LANES_RULE;
use super::{vocab_hint, PromptMaterial, STAGE2_PLAIN_LANGUAGE_RULE};
use crate::match_analysis::js::{js_fixed_num, js_num_string};
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::snapshot::SnapshotPlayer;
use crate::match_analysis::timeline::{render_card_lines, select_cards, ReviewMode, TimelineCard};
use crate::match_analysis::{MatchSnapshot, SnapshotTimeline};

const PLAYER_SCORE_RULE_HEAD: &str = "- 「一句话定档」与「责任归因」必须与【表现评估】的 label 立场一致，「责任归因」至少引用一项的等级词与数据或一类阵亡；label 为被连累时「责任归因」与「改进建议」必须点出【表现评估】里的「短板」；结论照抄，禁止另编。\n";
const NO_TIMELINE_EQUIP_RULE: &str =
    "- 禁止推荐或点评具体装备/符文/强化——材料未提供出装数据，装备名一律不许出现。";
const NO_TIMELINE_PROCESS_RULE: &str = concat!(
    "- **禁止把材料没有的过程行为当作本局事实**：材料无 timeline，\"他一直在刷野\"\"对线被压\"\"没参与团战\"这类过程描述全是编造。解读只能落在数字本身；「改进建议」可以给\"多参团/少单带\"式的未来建议，但不得断言本局发生过什么行为。\n",
    "  禁例：×「被越塔成渣」×「每次开团都在」×「游走支援不及时」;合规：「14 次死亡、参团率 25%，数字上是团队的负资产」。"
);
const NO_TIMELINE_NUMBER_NOTE: &str = "（含击杀归属、\"第几高\"类排名、时间点——材料里都没有）";
const TIMELINE_EQUIP_RULE: &str =
    "- 禁止推荐具体装备/符文/强化；出装只能引用 I 卡片里的成型时间与时间差。";
const TIMELINE_PROCESS_RULE: &str = concat!(
    "- **过程性描述必须带卡片编号**：本局过程只能来自【时间线事实卡片】，写到时刻、地点、团战、死亡时必须标编号，时间与数字照抄卡片；卡片没有的过程一律不许写。\n",
    "- 引用卡片只能写成方括号+卡片编号（如 [D4]、[F2]）；其他材料里的数字直接写，禁止发明任何别的方括号标记（如 [TS]）。"
);
const TIMELINE_BLAME_RULE: &str = "- 「责任归因」必须结合【队友状况】与【团队处境】：队友先崩或多人对线大幅落后时，要写清本人有多少是被连累（措辞参考\"被连累\"立场），不能把全队的问题算在本人头上；但不得推翻整局判定的 label——label 为犯罪/缚地灵时仍要指出本人的问题。";
const TIMELINE_BLAME_CITE: &str = "（必须引用【团队处境】里的至少一个数字）";
const LANE_BEHIND_THRESHOLD: i64 = 1500;
const TIE_EPSILON: f64 = 0.05;

/// 对位对比项：(取值, 中文名, 是否百分比, 差值小数位)
fn compare_fields(p: &SnapshotPlayer) -> [(f64, &'static str, bool, usize); 4] {
    [
        (p.damage_share, "伤害占比", true, 1),
        (p.gold_share, "经济占比", true, 1),
        (p.kda, "KDA", false, 2),
        (p.csm, "每分钟补刀", false, 1),
    ]
}

/// 【对位对比】（TS `laneCompareBlock`）
fn lane_compare_block(me: &SnapshotPlayer, opp: &SnapshotPlayer) -> String {
    let lines: Vec<String> = compare_fields(me)
        .iter()
        .zip(compare_fields(opp).iter())
        .map(|((a, cn, percent, digits), (b, _, _, _))| {
            let diff = a - b;
            let unit = if *percent { "%" } else { "" };
            let head = format!(
                "{cn} {}{unit} vs {}{unit}",
                js_num_string(*a),
                js_num_string(*b)
            );
            if diff.abs() < TIE_EPSILON {
                return format!("- {head}：持平");
            }
            let mag = js_num_string(js_fixed_num(diff.abs(), *digits));
            format!(
                "- {head}：{} {mag}{}",
                if diff > 0.0 { "高" } else { "低" },
                if *percent { " 个百分点" } else { "" }
            )
        })
        .collect();
    format!(
        "\n【对位对比（系统已算好，照抄结论，禁止自行比较大小）】（前者为目标玩家，后者为对位玩家）\n{}\n",
        lines.join("\n")
    )
}

/// 14 分钟对位经济的文字表述
fn lane_econ_text(diff: i64) -> String {
    if diff > 0 {
        format!("14分钟对位经济领先 {diff}")
    } else if diff < 0 {
        format!("14分钟对位经济落后 {}", -diff)
    } else {
        "14分钟与对位经济持平".to_string()
    }
}

/// 【队友状况】（TS `teammateBlock`）
fn teammate_block(
    mates: &[&SnapshotPlayer],
    snapshot: &MatchSnapshot,
    tl: Option<&SnapshotTimeline>,
    att: &Attribution,
) -> String {
    if mates.is_empty() {
        return String::new();
    }
    let has_lanes = snapshot.mode_context.has_lanes;
    let lines: Vec<String> = mates
        .iter()
        .map(|p| {
            let mut parts: Vec<String> = vec![p.name.clone(), p.champion.clone()];
            if has_lanes {
                parts.push(position_str(p.team_position).to_string());
            }
            parts.push(format!("KDA {}/{}/{}", p.kills, p.deaths, p.assists));
            parts.push(format!("经济占比 {}%", js_num_string(p.gold_share)));
            if let Some(v) = att
                .verdicts
                .iter()
                .find(|v| v.participant_id == p.participant_id)
            {
                parts.push(format!("整局判定 {}", label_str(v.label)));
            }
            let diff = tl
                .and_then(|t| t.team_context.get(&p.participant_id))
                .and_then(|c| c.lane_gold_diff14);
            if let (true, Some(d)) = (has_lanes, diff) {
                parts.push(lane_econ_text(d));
            }
            format!("- {}", parts.join("｜"))
        })
        .collect();
    format!(
        "\n【队友状况】（系统预先算好的事实）\n{}\n",
        lines.join("\n")
    )
}

/// 【团队处境】（TS `teamSituationBlock`；`lcu_deaths` 为目标的战绩死亡数）
fn team_situation_block(
    mates: &[&SnapshotPlayer],
    snapshot: &MatchSnapshot,
    tl: Option<&SnapshotTimeline>,
    pid: i64,
    lcu_deaths: Option<i64>,
) -> String {
    let ctx = tl.map(|t| &t.team_context);
    let Some(mine) = ctx.and_then(|c| c.get(&pid)) else {
        return String::new();
    };
    let mut lines = vec![format!(
        "- 你阵亡 {} 次，其中 {} 次发生在 ≥2 名队友已先阵亡（30 秒内）之后",
        lcu_deaths.unwrap_or(mine.deaths),
        mine.deaths_after_teammates_down
    )];
    if snapshot.mode_context.has_lanes {
        let behind: Vec<String> = mates
            .iter()
            .filter_map(|p| {
                let d = ctx
                    .and_then(|c| c.get(&p.participant_id))
                    .and_then(|c| c.lane_gold_diff14)?;
                (d < -LANE_BEHIND_THRESHOLD).then(|| format!("{}（落后 {}）", p.name, -d))
            })
            .collect();
        if !behind.is_empty() {
            lines.push(format!(
                "- 队友中 {} 人 14 分钟对线落后超过 {LANE_BEHIND_THRESHOLD} 经济：{}",
                behind.len(),
                behind.join("、")
            ));
        }
    }
    format!("\n【团队处境】\n{}\n", lines.join("\n"))
}

/// 单人复盘 prompt（TS `buildStage2PlayerPrompt`）
///
/// # 参数
/// - `extra_material`: A/B 评测的附加原始事件材料（生产传 `None`）
pub fn build_player_prompt(
    att: &Attribution,
    m: &PromptMaterial<'_>,
    participant_id: i64,
    vocab: &[String],
    extra_material: Option<&str>,
) -> String {
    let snapshot = m.snapshot;
    let players = &snapshot.players;
    let target = players.iter().find(|p| p.participant_id == participant_id);
    let target_block = match target {
        Some(t) => format!(
            "{}\n{}",
            identity(t),
            player_fact_card(t, m.profiles.get(&t.participant_id))
        ),
        None => "（未找到目标玩家快照）".to_string(),
    };
    let opponent = target
        .filter(|t| t.team_position != TeamPosition::Unknown)
        .and_then(|t| {
            players
                .iter()
                .find(|p| p.team_id != t.team_id && p.team_position == t.team_position)
        });
    let opponent_block = match opponent {
        Some(o) => format!(
            "{}\n{}",
            identity(o),
            player_fact_card(o, m.profiles.get(&o.participant_id))
        ),
        None => "无同位对位数据（该模式无分路概念，或对面缺同分路玩家）。".to_string(),
    };
    let compare_block = match (target, opponent) {
        (Some(t), Some(o)) => lane_compare_block(t, o),
        _ => String::new(),
    };
    let verdict_block = att
        .verdicts
        .iter()
        .find(|v| v.participant_id == participant_id)
        .map_or_else(
            || "该玩家未被列入整局归因（表现不在整局关键点名单里，属正常情况）。".to_string(),
            verdict_json,
        );

    let cards: &[TimelineCard] = m.timeline.map_or(&[], |t| t.cards.as_slice());
    let has_timeline = !cards.is_empty();
    let player_cards: Vec<&TimelineCard> = if has_timeline {
        select_cards(cards, ReviewMode::Player, Some(participant_id))
    } else {
        vec![]
    };
    let score_block = match (
        att.scores.as_ref().and_then(|s| s.get(&participant_id)),
        target,
    ) {
        (Some(brief), Some(t)) => {
            let ids: Option<HashSet<String>> =
                has_timeline.then(|| player_cards.iter().map(|c| c.id.clone()).collect());
            render_score_block(&[(t.name.as_str(), brief)], ids.as_ref())
        }
        _ => String::new(),
    };
    let timeline_block = if has_timeline {
        format!(
            "\n【时间线事实卡片】（系统从官方时间线预先算好的事实，引用时写编号；F 卡里的\"缺席\"也可用于建议）\n{}\n",
            render_card_lines(player_cards.iter().copied())
        )
    } else {
        String::new()
    };
    let mut mates: Vec<&SnapshotPlayer> = match target {
        Some(t) => players
            .iter()
            .filter(|p| p.team_id == t.team_id && p.participant_id != participant_id)
            .collect(),
        None => vec![],
    };
    mates.sort_by_key(|p| p.participant_id);
    let team_situation = if has_timeline {
        team_situation_block(
            &mates,
            snapshot,
            m.timeline,
            participant_id,
            target.map(|t| t.deaths),
        )
    } else {
        String::new()
    };
    let team_block = if has_timeline {
        format!(
            "{}{}",
            teammate_block(&mates, snapshot, m.timeline, att),
            team_situation
        )
    } else {
        String::new()
    };
    let raw_block = extra_material
        .filter(|e| !e.is_empty())
        .map(|e| format!("\n【本人关键时刻原始事件】（仅供参考，引用时仍须标卡片编号）\n{e}\n"))
        .unwrap_or_default();
    let key_moments = if has_timeline {
        "\n## 关键时刻\n- 3-5 条，按时间排序，每条以卡片编号开头，如「- [D2] 14:32 在小龙坑被皇子+妖姬集火……」，时间与数字照抄卡片\n"
    } else {
        ""
    };

    let mut s = String::new();
    s.push_str("你是 LOL 锐评写手。基于下面的材料，为**目标玩家一个人**写一份单人复盘 markdown。\n\n【模式上下文】\n");
    s.push_str(&snapshot.mode_context.description);
    s.push_str("\n\n【整局胜负因果】\n");
    s.push_str(&att.win_reason);
    s.push_str("\n\n【双方队伍】（提到队伍总数据只能照抄这里，并分清是哪一方的）\n");
    s.push_str(&team_fact_lines(snapshot, target.map(|t| t.team_id)));
    s.push_str(
        "\n\n【目标玩家】（快照事实，本次复盘的唯一主角；每行开头的英雄名就是该行数字的主人）\n",
    );
    s.push_str(&target_block);
    s.push_str("\n\n【对位玩家】（同分路的对面玩家，用于数字对比；这里的数字属于对位玩家，不是目标玩家的）\n");
    s.push_str(&opponent_block);
    s.push('\n');
    s.push_str(&compare_block);
    s.push_str("\n【整局归因中的判定】\n");
    s.push_str(&verdict_block);
    if !score_block.is_empty() {
        s.push('\n');
        s.push_str(&score_block);
    }
    s.push('\n');
    s.push_str(&timeline_block);
    s.push_str(&team_block);
    s.push_str(&raw_block);
    s.push_str("\n【输出严格按下面 markdown 模板，章节顺序与标题不可改】\n\n## 一句话定档\n{一句话给目标玩家本局定性：carry / 合格 / 拖后腿，要有梗感}\n\n## 数据面板解读\n- 3-4 条 bullet，逐项解读目标玩家最突出的数字（好坏都要说），每条带数字\n");
    s.push_str(key_moments);
    s.push_str("\n## 对位对比\n");
    s.push_str(if compare_block.is_empty() {
        "- 与对位玩家的关键数字对比（KDA/伤害占比/经济/补刀），谁压谁一目了然\n- 无对位数据时写\"无同位对位数据，跳过对比\""
    } else {
        "- 逐条照抄【对位对比】的结论（数字、高/低/持平、差值都不得改），可加锐评修辞，谁压谁一目了然"
    });
    s.push_str("\n\n## 责任归因\n{结合整局胜负因果与目标玩家的判定，说清这局的锅/功有多少在他；判定的 label 与 finalCall\n是结论基准，不得推翻——label 为\"正常\"时本段结论必须是中性（既不定罪也不吹捧），\n只许描述数字事实；未列入归因时基于快照数据独立判断}");
    if !team_situation.is_empty() {
        s.push_str(TIMELINE_BLAME_CITE);
    }
    s.push_str(
        "\n\n## 改进建议\n- 2-3 条针对目标玩家的可执行改进建议，必须建立在上面的数字证据上；\n",
    );
    s.push_str(if has_timeline {
        "  每条必须以卡片编号结尾（如「……[F3]」），只谈操作/决策/团战取舍/资源节奏"
    } else {
        "  只谈操作/决策/团战取舍/资源节奏，不谈出装"
    });
    s.push_str("\n\n【硬规则（违反任意一条即为废稿）】\n");
    if !score_block.is_empty() {
        s.push_str(PLAYER_SCORE_RULE_HEAD);
        s.push_str(PLAIN_SCORE_RULES);
        s.push('\n');
    }
    s.push_str("- 玩家的分路、英雄、胜负方只能照抄材料，禁止写材料之外的分路或英雄定位。\n- **每个数字只能写在它的主人名下**：事实卡每行开头的英雄名就是该行数字的主人，【对位玩家】的数字属于对位玩家，【双方队伍】的数字属于对应的一方。把别人的数字写成目标玩家的（或反过来）即为废稿。\n- 数字证据只能来自上面的材料，不能编造新数字；禁止做材料里没有字段支撑的数据性比较或断言");
    s.push_str(if has_timeline {
        "（击杀归属与时间点只能来自卡片）"
    } else {
        NO_TIMELINE_NUMBER_NOTE
    });
    s.push_str("。\n");
    s.push_str(if has_timeline {
        TIMELINE_EQUIP_RULE
    } else {
        NO_TIMELINE_EQUIP_RULE
    });
    s.push('\n');
    if !compare_block.is_empty() {
        s.push_str("- 「对位对比」一节只能照抄【对位对比】里的结论，禁止自行比较大小、另算差值或改写方向（如把\"高\"写成\"仅\"）。\n");
    }
    s.push_str("- 材料字段值为 null 表示无数据（如国服战绩不下发视野数据），禁止当 0 解读、禁止据此评价。\n");
    if has_timeline {
        s.push_str(TIMELINE_PROCESS_RULE);
        if !team_situation.is_empty() {
            s.push('\n');
            s.push_str(TIMELINE_BLAME_RULE);
        }
    } else {
        s.push_str(NO_TIMELINE_PROCESS_RULE);
    }
    s.push_str("\n- 目标玩家是打野时补刀低、是辅助时伤害占比/经济占比低，都不构成负面证据（位置本分），不要据此定档。\n- 近期画像为「无数据」时禁止评价熟练度/补位；标注「补位」时用\"补位\"宽容措辞。\n- 禁止编造技能机制或版本改动——材料没给就不提。");
    if !snapshot.mode_context.has_lanes {
        s.push_str(NO_LANES_RULE);
    }
    s.push_str("\n\n");
    s.push_str(STAGE2_PLAIN_LANGUAGE_RULE);
    s.push_str("\n\n【语气原则】\n- 锐评感优先：有梗、戏谑、网感\n- 不辱骂、不地域黑、不人身攻击（生理特征、家庭关系、外貌等）\n\n");
    s.push_str(&vocab_hint(vocab));
    s.push('\n');
    s
}
