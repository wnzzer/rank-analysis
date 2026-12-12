//! # 对局搜索提示词（TS `matchSearch/prompt.ts` 逐字移植）
//!
//! 反幻觉设计（同 TS）：英雄清单（id|官方名|昵称|称号）与队列清单整体注入，模型只许从清单选 id；
//! 注入今天日期与带具体日期的换算示例，让「这个月 / 前两天」被解析成绝对日期。

use serde::{Deserialize, Serialize};

use super::date::{days_ago, prev_month_cn, prev_month_range_json};

/// 英雄清单一项（`get_champion_options` 的子集）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChampionEntry {
    pub value: i64,
    pub label: String,
    pub nickname: String,
    pub real_name: String,
}

/// 队列清单一项（`get_game_modes`；`value = 0` 的「全部」在拼装与白名单里都滤掉）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ModeEntry {
    pub label: String,
    pub value: i64,
}

/// 提示词上下文
pub struct PromptContext {
    /// 今天 `YYYY-MM-DD`（本地日期，计划主控修订 R1）
    pub today: String,
    pub champions: Vec<ChampionEntry>,
    pub modes: Vec<ModeEntry>,
}

/// 一次解析请求的系统 / 用户提示词
pub struct MatchSearchPrompt {
    pub system: &'static str,
    pub user: String,
}

/// 系统提示词（与 TS `SYSTEM_PROMPT` 逐字节相同）
pub const SYSTEM_PROMPT: &str = r#"你是英雄联盟战绩检索条件解析器。把玩家对某些对局的自然语言描述解析为 JSON 检索条件,只输出一个 JSON 对象,不要任何解释。

输出 schema(所有字段可省略,省略视为不筛该维度):
{
  "timeRange": { "from": "YYYY-MM-DD 或 null", "to": "YYYY-MM-DD 或 null" },
  "selfChampionIds": [说话人自己使用的英雄id],
  "allyChampionIds": [队友(不含说话人)使用的英雄id],
  "enemyChampionIds": [对面使用的英雄id],
  "myTeamChampionIds": [说话人这边出现过的英雄id(含本人)],
  "result": "win" | "loss" | "any",
  "queueIds": [队列id],
  "playerNames": ["提到的玩家名,保留原样(可含#tag)"],
  "selfPositions": ["说话人自己玩的位置: TOP|JUNGLE|MIDDLE|BOTTOM|UTILITY"],
  "intent": "list" | "count_encounters"
}

规则:
1. 英雄 id 只能从下方英雄清单里选,俗称/绰号对照清单归一;清单里没有的英雄一律忽略。
2. 「我用X」→ selfChampionIds;「队友有X」→ allyChampionIds;「对面/敌方有X」→ enemyChampionIds;「忘了自己玩的什么,但这边有X」这类不确定是不是自己在用的 → myTeamChampionIds。
3. 相对时间按「今天」换算成绝对日期:口语的「这个月/最近一个月/近一个月」一律取最近 30 天(from = 今天-30天,to 省略);「上周/最近一周」取最近 7 天;「前两天」取最近 3 天;只有明确点名某个日历月(如「8月」)才用该月 1 日到月末。to 不得晚于今天,「至今」直接省略 to。完全没提时间就不要输出 timeRange。
4. 「跟某某碰见/遇到几次」这类统计问题 → intent = "count_encounters",玩家名进 playerNames;其余 intent = "list"。
5. selfPositions **只有用户明确说了位置词**(上单/上路=TOP、打野=JUNGLE、中单/中路=MIDDLE、下路/AD/射手=BOTTOM、辅助=UTILITY)才填;禁止从英雄名推断位置(「我玩亚索」只说明英雄,不说明位置);大乱斗/斗魂等无分路模式不填。
6. 队列映射:「排位」没细分时 = [420,440];「单双排」=420;「灵活组排」=440;「匹配」=430;其余按队列清单名称对应。
7. 不确定的信息宁可省略,不要猜。所有数字必须来自清单,禁止编造。"#;

/// 构造解析请求的系统 / 用户提示词（TS `buildMatchSearchPrompt`）
///
/// # 参数
/// - `text`: 玩家描述（编排层传入的是标准化文本，计划决定 3）
/// - `ctx`: 日期、英雄、队列；按给定顺序拼，不排序
pub fn build_match_search_prompt(text: &str, ctx: &PromptContext) -> MatchSearchPrompt {
    let champion_lines = ctx
        .champions
        .iter()
        .map(|c| format!("{}|{}|{}|{}", c.value, c.label, c.nickname, c.real_name))
        .collect::<Vec<_>>()
        .join("\n");
    let mode_lines = ctx
        .modes
        .iter()
        .filter(|m| m.value > 0)
        .map(|m| format!("{}|{}", m.value, m.label))
        .collect::<Vec<_>>()
        .join("\n");
    // few-shot 时间换算示例：qwen-flash 对抽象规则不敏感，给带具体日期的样例（同 TS）
    let d30 = days_ago(&ctx.today, 30);
    let d7 = days_ago(&ctx.today, 7);
    let d3 = days_ago(&ctx.today, 3);
    let month_cn = prev_month_cn(&ctx.today);
    let month_range = prev_month_range_json(&ctx.today);
    let user = [
        "今天是 ",
        ctx.today.as_str(),
        "。\n\n时间换算示例(严格照此风格):\n",
        "- 「这个月/最近一个月/近一个月」→ {\"from\":\"",
        d30.as_str(),
        "\",\"to\":null}\n",
        "- 「上周/最近一周」→ {\"from\":\"",
        d7.as_str(),
        "\",\"to\":null}\n",
        "- 「前两天」→ {\"from\":\"",
        d3.as_str(),
        "\",\"to\":null}\n",
        "- 明确点名某日历月(如「",
        month_cn.as_str(),
        "」)才用该月边界 → ",
        month_range.as_str(),
        "\n\n英雄清单(id|官方名|昵称|称号):\n",
        champion_lines.as_str(),
        "\n\n队列清单(id|名称):\n",
        mode_lines.as_str(),
        "\n\n玩家描述:\n",
        text,
        "\n\n请输出 JSON 检索条件。",
    ]
    .concat();
    MatchSearchPrompt {
        system: SYSTEM_PROMPT,
        user,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn champ(value: i64, label: &str, nickname: &str, real_name: &str) -> ChampionEntry {
        ChampionEntry {
            value,
            label: label.into(),
            nickname: nickname.into(),
            real_name: real_name.into(),
        }
    }

    fn ctx() -> PromptContext {
        PromptContext {
            today: "2026-09-01".into(),
            champions: vec![
                champ(51, "皮城女警", "女警 (Caitlyn)", "凯特琳"),
                champ(222, "暴走萝莉", "金克丝 (Jinx)", "金克丝"),
            ],
            modes: vec![
                ModeEntry {
                    label: "全部".into(),
                    value: 0,
                },
                ModeEntry {
                    label: "单双排位".into(),
                    value: 420,
                },
                ModeEntry {
                    label: "极地大乱斗".into(),
                    value: 450,
                },
            ],
        }
    }

    // ---- TS prompt.spec ----

    #[test]
    fn user_prompt_injects_today_champions_modes_and_text() {
        let p = build_match_search_prompt("这个月我用女警赢的那把", &ctx());
        assert!(p.user.contains("2026-09-01"));
        assert!(p.user.contains("51|皮城女警|女警 (Caitlyn)|凯特琳"));
        assert!(p.user.contains("420|单双排位"));
        assert!(p.user.contains("这个月我用女警赢的那把"));
    }

    #[test]
    fn system_prompt_constrains_ids_json_and_uncertainty() {
        let p = build_match_search_prompt("随便", &ctx());
        assert!(p.system.contains("JSON"));
        assert!(p.system.contains("清单"));
        assert!(p.system.contains("myTeamChampionIds"));
    }

    #[test]
    fn user_prompt_has_dated_examples() {
        let p = build_match_search_prompt("这个月", &ctx());
        assert!(p.user.contains("2026-08-02"));
        assert!(p.user.contains("2026-08-25"));
    }

    // ---- 逐字形状 ----

    #[test]
    fn user_prompt_exact_shape() {
        let p = build_match_search_prompt("我打野赢的", &ctx());
        let want = "今天是 2026-09-01。\n\n时间换算示例(严格照此风格):\n\
- 「这个月/最近一个月/近一个月」→ {\"from\":\"2026-08-02\",\"to\":null}\n\
- 「上周/最近一周」→ {\"from\":\"2026-08-25\",\"to\":null}\n\
- 「前两天」→ {\"from\":\"2026-08-29\",\"to\":null}\n\
- 明确点名某日历月(如「8月」)才用该月边界 → {\"from\":\"2026-08-01\",\"to\":\"2026-08-31\"}\n\n\
英雄清单(id|官方名|昵称|称号):\n51|皮城女警|女警 (Caitlyn)|凯特琳\n222|暴走萝莉|金克丝 (Jinx)|金克丝\n\n\
队列清单(id|名称):\n420|单双排位\n450|极地大乱斗\n\n玩家描述:\n我打野赢的\n\n请输出 JSON 检索条件。";
        assert_eq!(p.user, want);
    }

    #[test]
    fn system_prompt_head_and_tail() {
        assert!(SYSTEM_PROMPT.starts_with("你是英雄联盟战绩检索条件解析器。"));
        assert!(SYSTEM_PROMPT.ends_with("所有数字必须来自清单,禁止编造。"));
        assert!(!SYSTEM_PROMPT.contains('\r'));
    }
}
