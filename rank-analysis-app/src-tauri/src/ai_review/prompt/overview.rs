//! # Stage 2 整局锐评 prompt（TS `matchDetail/prompts/stage2-critique.ts`）

use std::collections::HashSet;

use super::attribution::{
    attribution_json, label_str, render_score_block, Attribution, Verdict, PLAIN_SCORE_RULES,
};
use super::fact_card::{position_cn, team_fact_lines};
use super::{vocab_hint, PromptMaterial, STAGE2_PLAIN_LANGUAGE_RULE};
use crate::match_analysis::js::{js_fixed_num, js_num_string};
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::timeline::{render_card_lines, visible_cards, ReviewMode, TimelineCard};
use crate::match_analysis::MatchSnapshot;

/// 有【表现评估】时追加的立场规则（后接 [`PLAIN_SCORE_RULES`]）
const SCORE_RULE_HEAD: &str = "- 【表现评估】是系统算好的结论：label 只能照抄，禁止改判；每位上榜玩家的「锐评一句」由你按其 label 立场写出，并点出该玩家最突出的一项（照抄等级词与括号里的数据，如「对线大幅落后」配上对位经济差）或一类阵亡；甩锅玩家在惋惜之外必须点出【表现评估】里列出的「短板」（如对线落后），不许只夸。\n";

/// 无时间线时的过程性叙事禁令（原文）
const NO_TIMELINE_NARRATIVE_RULE: &str = concat!(
    "- **禁止过程性行为叙事**：材料没有 timeline，\"队友死了他还在刷野\"\"不拉扯也不开团\"\"对线被压\"\"游走支援\"这类描述本局过程的话全是编造，一个字都不许写。锐评的梗只能落在已给数字上（如\"9 次死亡\"可以调侃成\"提款机\"，但不能编他\"在干什么\"）。\n",
    "  禁例（这些真实废稿都在给数字编画面，同类表达全部禁止）：\n",
    "  ×「开团如砍瓜切菜」×「几乎每次开团都有他」×「被越塔成渣」×「野区成送葬场」×「靠开团撑起节奏」\n",
    "  合规改写：「48.5% 参团率，队里每个人头都有他一份」「14 次死亡，对面的经济来源写着他的名字」——只放大数字本身，不描述画面。"
);

/// 有时间线时替换上面整条
const TIMELINE_NARRATIVE_RULE: &str = concat!(
    "- **过程性描述必须带卡片编号**：【时间线事实卡片】是唯一可信的过程材料。写到某个时刻、团战、死亡地点、出装时间时，必须在句中标注卡片编号（如「[F2] 大龙团 0 换 4」），时间与数字照抄卡片；没有卡片支撑的过程画面一律不许写。\n",
    "- 关键证据至少 2 条引用卡片编号。\n",
    "- 引用卡片只能写成方括号+卡片编号（如 [D4]、[F2]）；其他材料里的数字直接写，禁止发明任何别的方括号标记（如 [TS]）。"
);

/// 【模式上下文】之后到四条硬规则为止的固定模板
const TEMPLATE_AND_RULES: &str = concat!(
    "\n\n【输出严格按下面 markdown 模板，章节顺序与标题不可改】\n\n",
    "## 一句话定论\n{用一句锐评点明胜负 + 当局最显眼的人，要有梗感}\n\n",
    "## 谁打得好\n- {名字}：{锐评一句} — {数字证据}\n- 没有突出表现时，写\"本局都是混子局，没人称得上扛把子\"\n\n",
    "## 谁要背锅\n- {名字}：{锐评一句} — {数字证据}\n- 没有明显背锅时，写\"本局没人能甩锅，混战自有命数\"\n\n",
    "## 谁被打爆 / 甩锅\n- {名字 + 哪类}：{锐评一句} — {数字证据 + 申辩理由（如有）}\n- 没有则写\"无明显被针对者\"\n\n",
    "## 关键证据\n- 3-5 条 bullet，每条带至少 1 个数字\n- 优先选 evidenceMetrics 里 teamRank 极端的指标\n\n",
    "【硬规则（违反任意一条即为废稿）】\n",
    "- 章节归属由名册里的 label 固定映射，禁止自行挪动：Carry/碾压/尽力 →「谁打得好」（Carry 写在第一条）；犯罪/缚地灵 →「谁要背锅」；被爆/甩锅 →「谁被打爆 / 甩锅」；正常 → 不单独上榜（只可出现在关键证据）。尽力只给败方，肯定其表现但不能写成获胜；碾压表示对线优势。每名玩家只能出现在自己 label 对应的那一个章节，禁止同一人重复上榜多个章节。\n",
    "- 玩家的分路、英雄、胜负方只能照抄【玩家名册】——禁止写名册之外的分路（例如把下路玩家写成\"中路\"），禁止臆造英雄定位；名册没给分路的玩家，全文不得提及其分路。\n",
    "- **每个数字只能写在它的主人名下**：某条 verdict 的 evidenceMetrics 属于该 verdict 的玩家；note 里提到的对位玩家数字属于对位玩家，引用时必须点出对位玩家的英雄名；队伍总数据只能照抄【双方队伍】并写清哪一方。把 A 的数字写到 B 头上即为废稿。\n",
    "- 禁止编造材料外的数据性比较或断言——任何\"A 比 B 多/少\"式说法，A 和 B 都必须是 evidenceMetrics 里给出的数字；夸张修辞必须建立在已给出的数字上。\n"
);

/// 立场规则
const STANCE_RULE: &str = "\n- **措辞立场必须与 label 一致**：Carry 是本局带飞的人，要明确夸奖（可以用\"带飞\"\"扛起全队\"这类说法），禁止只写\"还行\"\"中规中矩\"；被爆/甩锅是受害者，用同情、惋惜、鸣不平的角度写，禁止出现\"坑队友\"\"拖后腿\"式责备；犯罪/缚地灵才允许责备口吻。立场写反即为废稿。";

/// 无分路模式的分路词禁令（整局 / 单人共用）
pub(crate) const NO_LANES_RULE: &str =
    "\n- 本模式无分路：全文禁止出现任何分路词（上单/中单/下路/打野/辅助位/上路/中路/对线）。";

/// 【语气原则】（整局版）
const TONE: &str = concat!(
    "\n\n【语气原则】\n",
    "- 锐评感优先：有梗、戏谑、网感\n",
    "- 不辱骂、不地域黑、不人身攻击（生理特征、家庭关系、外貌等）\n",
    "- mitigatingFactors 必须体现在评价中（如 'off-role' → 应有\"在补位\"或\"非主玩位置\"的宽容措辞）\n",
    "- 数字证据必须来自归因 JSON 的 evidenceMetrics 字段，不能编造新数字\n",
    "- finalCall 是系统按标签生成的结论骨架，markdown 中要按 label 立场用自己的话写出锐评，不要原样照搬\n\n"
);

/// 差值 → 「领先 N / 落后 N / 持平」
fn diff_phrase(label: &str, d: f64, unit: &str) -> String {
    if d == 0.0 {
        return format!("{label}持平");
    }
    format!(
        "{label}{} {}{unit}",
        if d > 0.0 { "领先" } else { "落后" },
        js_num_string(js_fixed_num(d.abs(), 2))
    )
}

/// 名册一行：`- 名字｜英雄｜分路｜胜负方｜label｜终局对位X：经济落后 N、…`（缺的段省略）
fn roster_line(v: &Verdict, snapshot: &MatchSnapshot) -> String {
    let opp = snapshot
        .players
        .iter()
        .find(|p| p.participant_id == v.participant_id)
        .and_then(|p| p.vs_lane_opponent.as_ref());
    let position = v
        .team_position
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(TeamPosition::parse_lane)
        .and_then(position_cn)
        .map(str::to_string);
    let opp_seg = opp.map(|o| {
        format!(
            "终局对位{}：{}",
            o.opponent_champion,
            [
                diff_phrase("经济", o.gold_diff as f64, ""),
                diff_phrase("补刀", o.cs_diff as f64, ""),
                diff_phrase("伤害占比", o.damage_share_diff, "%"),
            ]
            .join("、")
        )
    });
    let segs: Vec<String> = [
        Some(v.name.clone()),
        v.champion.clone(),
        position,
        v.team_result.clone(),
        Some(label_str(v.label).to_string()),
        opp_seg,
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect();
    format!("- {}", segs.join("｜"))
}

/// 整局锐评 prompt（TS `buildStage2Prompt`）
pub fn build_overview_prompt(
    att: &Attribution,
    m: &PromptMaterial<'_>,
    vocab: &[String],
) -> String {
    let snapshot = m.snapshot;
    let cards: &[TimelineCard] = m.timeline.map_or(&[], |t| t.cards.as_slice());
    let has_cards = !cards.is_empty();
    let shown: Vec<&TimelineCard> = if has_cards {
        visible_cards(cards, ReviewMode::Overview, None, None)
    } else {
        vec![]
    };
    let shown_ids: Option<HashSet<String>> =
        has_cards.then(|| shown.iter().map(|c| c.id.clone()).collect());
    let score_block = match &att.scores {
        Some(scores) => {
            let rows: Vec<(&str, &super::attribution::ScoreBrief)> = att
                .verdicts
                .iter()
                .filter_map(|v| scores.get(&v.participant_id).map(|b| (v.name.as_str(), b)))
                .collect();
            render_score_block(&rows, shown_ids.as_ref())
        }
        None => String::new(),
    };
    let timeline_block = if has_cards {
        format!(
            "\n【时间线事实卡片】（系统从官方时间线预先算好的事实，引用时写编号）\n{}\n",
            render_card_lines(shown.iter().copied())
        )
    } else {
        String::new()
    };
    let roster: Vec<String> = att
        .verdicts
        .iter()
        .map(|v| roster_line(v, snapshot))
        .collect();

    let mut s = String::new();
    s.push_str("你是 LOL 锐评写手。基于已经给出的归因 JSON，转写为锐评 markdown 给玩家看。\n\n【输入：归因结果】\n");
    s.push_str(&attribution_json(&att.win_reason, &att.verdicts));
    s.push_str("\n\n【玩家名册】（快照事实：名字｜英雄｜分路｜胜负方｜label｜终局对位差值，禁止偏离；领先/落后照抄，不得写反）\n");
    s.push_str(&roster.join("\n"));
    if !score_block.is_empty() {
        s.push_str("\n\n");
        s.push_str(&score_block);
    }
    s.push_str("\n\n【双方队伍】（提到队伍总数据只能照抄这里，并写清是胜方还是败方的）\n");
    s.push_str(&team_fact_lines(snapshot, None));
    s.push_str("\n\n【模式上下文】\n");
    s.push_str(&snapshot.mode_context.description);
    s.push_str(&timeline_block);
    s.push_str(TEMPLATE_AND_RULES);
    s.push_str(if has_cards {
        TIMELINE_NARRATIVE_RULE
    } else {
        NO_TIMELINE_NARRATIVE_RULE
    });
    s.push_str(STANCE_RULE);
    if !score_block.is_empty() {
        s.push('\n');
        s.push_str(SCORE_RULE_HEAD);
        s.push_str(PLAIN_SCORE_RULES);
    }
    s.push_str("\n- ");
    s.push_str(if has_cards {
        "禁止推荐具体装备/符文/强化；出装只能引用 I 卡片里的成型时间与时间差。"
    } else {
        "禁止推荐或点评具体装备/符文/强化——材料未提供出装数据，装备名一律不许出现。"
    });
    if !snapshot.mode_context.has_lanes {
        s.push_str(NO_LANES_RULE);
    }
    s.push_str("\n\n");
    s.push_str(STAGE2_PLAIN_LANGUAGE_RULE);
    s.push_str(TONE);
    s.push_str(&vocab_hint(vocab));
    s.push('\n');
    s
}
