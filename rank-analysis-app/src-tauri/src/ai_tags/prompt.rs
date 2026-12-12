//! # 两阶段提示词（TS `tagSuggest/prompts/stage1-profile.ts` + `stage2-naming.ts` 逐字移植）
//!
//! 阶段 1：风格摘要 + 候选信号（不含标签名，不举梗词）；阶段 2：基于候选 + 词库 + 反重复禁用名命名。

use super::features::GameFeature;
use super::jsjson::JsJson;
use super::validator::ProfileSummary;

/// 阶段 1 系统提示词（与 TS `STAGE1_SYSTEM_PROMPT` 逐字节相同）
pub const STAGE1_SYSTEM_PROMPT: &str = r#"你是 LOL 数据分析师。我会给你一位玩家近期对局的特征数组（赢/输两个桶），任务是提炼"这个玩家赢的时候像什么、输的时候像什么"。

【关键约束】
- 不输出标签名（命名由后续阶段完成）
- 排位 (420/440) 与娱乐模式必须按 queue 分桶，不能混
- 每个 candidate 必须有 sampleSize ≥ 5 局支撑
- 至少输出 4 个 goodCandidate、4 个 badCandidate（不够时也尽量凑足 4 个，可以放宽阈值）

【每场对局含字段】
win / queueId / queueName / champion / durationMin / kda /
damage / dpm / gold / gpm / cs / csm / killParticipation /
damageShare / damageTakenShare / wardScore / multiKillsMax /
lane / teamPosition

【metric 白名单】（candidate.metric 只能取以下值）
kda / kills / deaths / damage / dpm / gold / gpm / cs / csm /
killParticipation / damageShare / damageTakenShare / wardScore /
multiKillsMax / streak

【输出严格 JSON】
{
  "styleSummary": "≤120 字的整体总结",
  "modeBreakdown": [
    {
      "queueIds": [420, 440],
      "queueName": "单双排位",
      "winSignals": ["..."],
      "lossSignals": ["..."],
      "sampleSize": 12
    }
  ],
  "goodCandidates": [
    {
      "id": "g1",
      "metric": "kda",
      "queueIds": [420, 440],
      "direction": ">=",
      "threshold": 4.5,
      "countMin": 5,
      "evidence": "排位 KDA≥4.5 共 6 局，胜率 83%",
      "vibe": ["输出型", "稳健"]
    }
  ],
  "badCandidates": [ ... 同上结构 ... ]
}

【candidate.direction 取值约定】
- metric 为数值字段（kda/damage 等）时：direction ∈ { ">", ">=", "<", "<=", "==", "!=" }
- metric 为 "streak" 时：direction ∈ { "win", "loss" }，threshold 写 0，countMin 用作连续场次门槛

【vibe 数组】2-4 个形容词或意象词（如"输出型"、"独狼"、"暮气"、"碎片化"）。
这些词是给命名阶段的风格指南，不是最终标签名，避免使用具体梗词。

【输出要求】
- 只输出严格 JSON，不要在外面套 markdown 代码块
- 不要写任何标签命名（这一步只产候选信号）"#;

/// 阶段 1 用户提示词（TS `buildStage1UserPrompt`）：赢 / 输两个带标题的 JSON 块
pub fn build_stage1_user_prompt(wins: &[GameFeature], losses: &[GameFeature]) -> String {
    let arr =
        |fs: &[GameFeature]| JsJson::Arr(fs.iter().map(GameFeature::to_js).collect()).stringify();
    format!(
        "赢局 (N={}):\n{}\n\n输局 (N={}):\n{}",
        wins.len(),
        arr(wins),
        losses.len(),
        arr(losses)
    )
}

const PERMANENT_BANNED_LITERAL: &str = "送葬人、carry王、演员王、送人头";

/// 阶段 2 系统提示词开头（到「【风格摘要】\n」为止）
const STAGE2_HEAD: &str = r#"你是 LOL 锐评命名师。基于玩家风格摘要 + 候选信号 + 词库提示，为每个候选起一个 2-7 字的锐评标签。

【创作原则】
- 锐评感优先：要有梗、能让人会心一笑
- "不人身攻击"是唯一红线（无辱骂、无地域黑、无生理攻击）
- 好/坏标签命名情绪必须匹配：
  • 好标签：褒义、中性调侃、或带制胜反讽。允许 self-aware 戏谑但不能纯贬义
  • 坏标签：调侃或贬义。禁止刺客王这种纯褒义命名给"坏"分类
- desc 长度 10-30 字，且必须精确反映 candidate 的 metric / queueName / threshold / countMin
- desc 里出现的模式名严守 queueName（如 "大乱斗" 与 "海克斯乱斗" 是两个不同模式，不要混用）

【风格摘要】
"#;

/// 阶段 2 系统提示词结尾（从「【输出严格 JSON】」起）
const STAGE2_TAIL: &str = r#"【输出严格 JSON】
{
  "good": [
    { "id": "g1", "name": "...", "desc": "..." }
  ],
  "bad": [
    { "id": "b1", "name": "...", "desc": "..." }
  ],
  "skipped": []
}

【选择策略】
- 从 goodCandidates 中挑 3 个最有梗的命名，其余 candidate id 放入 skipped
- bad 同上
- 创意优先，不必每个 candidate 都命名
- 输出只放 JSON，不要外裹 markdown 代码块"#;

/// 阶段 2 系统提示词（TS `buildStage2SystemPrompt`；词库与禁用名每次动态注入）
pub fn build_stage2_system_prompt(
    style_summary: &str,
    vocab_sample: &[String],
    recently_used: &[String],
) -> String {
    let join = |v: &[String]| {
        if v.is_empty() {
            "(无)".to_string()
        } else {
            v.join("、")
        }
    };
    let vocab_line = join(vocab_sample);
    let recent_line = join(recently_used);
    [
        STAGE2_HEAD,
        style_summary,
        "\n\n【词库提示】（可采用、可创造新词、但避免下列旧梗 / 禁用词）\n",
        vocab_line.as_str(),
        "\n\n【禁用词】\n近期已用过：",
        recent_line.as_str(),
        "\n永久禁用（俗套）：",
        PERMANENT_BANNED_LITERAL,
        "\n\n",
        STAGE2_TAIL,
    ]
    .concat()
}

/// 阶段 2 用户提示词（TS `buildStage2UserPrompt`）：候选数组原样 `JSON.stringify`，不重复风格摘要
pub fn build_stage2_user_prompt(profile: &ProfileSummary) -> String {
    JsJson::obj(vec![
        ("goodCandidates", profile.good_raw.clone()),
        ("badCandidates", profile.bad_raw.clone()),
    ])
    .stringify()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_tags::features::Kda;
    use crate::ai_tags::validator::Candidate;

    fn gf(win: bool) -> GameFeature {
        GameFeature {
            win,
            champion_id: 64.0,
            queue_id: 420.0,
            queue_name: "单双排位".into(),
            duration_min: 30.0,
            kda: Kda {
                k: 10.0,
                d: 5.0,
                a: 15.0,
                ratio: 5.0,
            },
            damage: 30000.0,
            gold: 15000.0,
            cs: 200.0,
            kill_participation: 0.8,
            damage_share: 0.3,
            damage_taken_share: 0.2,
            ward_score: 20.0,
            multi_kills_max: 3,
            dpm: 1000.0,
            gpm: 500.0,
            csm: 6.7,
            lane: "JUNGLE".into(),
            team_position: "JUNGLE",
        }
    }

    fn sample_profile() -> ProfileSummary {
        let good_raw = JsJson::parse(r#"[{"id":"g1","metric":"kda","queueIds":[420,440],"direction":">=","threshold":4.5,"countMin":5,"evidence":"排位 KDA≥4.5 共 6 局","vibe":["carry"]}]"#).unwrap();
        let bad_raw = JsJson::parse(r#"[{"id":"b1","metric":"streak","queueIds":[420,440],"direction":"loss","threshold":0,"countMin":3,"evidence":"近 3 场连败","vibe":["暮气"]}]"#).unwrap();
        ProfileSummary {
            style_summary: "该玩家擅长野区控制 + 高 KDA。".into(),
            good_candidates: vec![Candidate {
                id: "g1".into(),
                metric: "kda".into(),
                queue_ids: vec![420.0, 440.0],
                direction: ">=".into(),
                threshold: 4.5,
                count_min: 5.0,
            }],
            bad_candidates: vec![Candidate {
                id: "b1".into(),
                metric: "streak".into(),
                queue_ids: vec![420.0, 440.0],
                direction: "loss".into(),
                threshold: 0.0,
                count_min: 3.0,
            }],
            good_raw,
            bad_raw,
        }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn sys2(vocab: &[&str], recent: &[&str]) -> String {
        build_stage2_system_prompt(&sample_profile().style_summary, &s(vocab), &s(recent))
    }

    // ---- TS stage1-profile.spec ----

    #[test]
    fn stage1_role_is_analyst_without_naming() {
        assert!(STAGE1_SYSTEM_PROMPT.contains("数据分析师"));
        assert!(STAGE1_SYSTEM_PROMPT.contains("不输出标签名"));
    }

    #[test]
    fn stage1_requires_sample_size() {
        assert!(STAGE1_SYSTEM_PROMPT.contains("sampleSize"));
        assert!(STAGE1_SYSTEM_PROMPT.contains("≥ 5"));
    }

    #[test]
    fn stage1_warns_about_queue_buckets() {
        for w in ["420", "440", "分桶"] {
            assert!(STAGE1_SYSTEM_PROMPT.contains(w), "{w}");
        }
    }

    #[test]
    fn stage1_lists_input_fields() {
        for w in ["killParticipation", "damageShare", "teamPosition"] {
            assert!(STAGE1_SYSTEM_PROMPT.contains(w), "{w}");
        }
    }

    #[test]
    fn stage1_declares_metric_whitelist() {
        for w in ["kda", "multiKillsMax", "streak"] {
            assert!(STAGE1_SYSTEM_PROMPT.contains(w), "{w}");
        }
    }

    #[test]
    fn stage1_embeds_output_schema() {
        for w in ["goodCandidates", "badCandidates", "modeBreakdown"] {
            assert!(STAGE1_SYSTEM_PROMPT.contains(w), "{w}");
        }
    }

    #[test]
    fn stage1_has_no_tag_name_exemplars() {
        for w in ["排位送葬人", "海克斯送葬", "排位刺客"] {
            assert!(!STAGE1_SYSTEM_PROMPT.contains(w), "{w}");
        }
    }

    #[test]
    fn stage1_vibe_is_style_guidance() {
        assert!(STAGE1_SYSTEM_PROMPT.contains("vibe"));
        assert!(STAGE1_SYSTEM_PROMPT.contains("风格指南"));
    }

    #[test]
    fn stage1_user_reports_counts() {
        let p = build_stage1_user_prompt(&[gf(true), gf(true)], &[gf(false)]);
        assert!(p.contains("赢局 (N=2)"));
        assert!(p.contains("输局 (N=1)"));
    }

    #[test]
    fn stage1_user_embeds_feature_json() {
        let p = build_stage1_user_prompt(&[gf(true)], &[]);
        assert!(p.contains(r#""championId":64"#));
        assert!(p.contains(r#""queueName":"单双排位""#));
    }

    #[test]
    fn stage1_user_handles_empty() {
        assert_eq!(
            build_stage1_user_prompt(&[], &[]),
            "赢局 (N=0):\n[]\n\n输局 (N=0):\n[]"
        );
    }

    // ---- TS stage2-naming.spec ----

    #[test]
    fn stage2_role() {
        assert!(sys2(&["雕花匠"], &[]).contains("锐评命名师"));
    }

    #[test]
    fn stage2_embeds_style_summary() {
        assert!(sys2(&["雕花匠"], &[]).contains("该玩家擅长野区控制"));
    }

    #[test]
    fn stage2_embeds_vocab() {
        let p = sys2(&["屠夫", "夜枭"], &[]);
        assert!(p.contains("屠夫") && p.contains("夜枭"));
    }

    #[test]
    fn stage2_embeds_recent_names() {
        let p = sys2(&[], &["雕花匠", "佛系"]);
        assert!(p.contains("雕花匠") && p.contains("佛系") && p.contains("禁用词"));
    }

    #[test]
    fn stage2_embeds_permanent_bans() {
        let p = sys2(&[], &[]);
        for w in ["送葬人", "carry王", "演员王", "送人头"] {
            assert!(p.contains(w), "{w}");
        }
    }

    #[test]
    fn stage2_red_line() {
        assert!(sys2(&[], &[]).contains("不人身攻击"));
    }

    #[test]
    fn stage2_name_length() {
        assert!(sys2(&[], &[]).contains("2-7"));
    }

    #[test]
    fn stage2_desc_length() {
        assert!(sys2(&[], &[]).contains("10-30"));
    }

    #[test]
    fn stage2_queue_name_reminder() {
        assert!(sys2(&[], &[]).contains("queueName"));
    }

    #[test]
    fn stage2_output_shape() {
        let p = sys2(&[], &[]);
        for w in ["\"good\"", "\"bad\"", "\"skipped\""] {
            assert!(p.contains(w), "{w}");
        }
    }

    #[test]
    fn stage2_has_no_condition_schema() {
        let p = sys2(&[], &[]);
        for w in ["MatchFilter", "MatchRefresh", "\"type\":\"and\""] {
            assert!(!p.contains(w), "{w}");
        }
    }

    #[test]
    fn stage2_tone_guidance() {
        let p = sys2(&[], &[]);
        assert!(p.contains("好标签") && p.contains("坏标签"));
    }

    #[test]
    fn stage2_user_serializes_candidates() {
        let p = build_stage2_user_prompt(&sample_profile());
        for w in [
            "goodCandidates",
            "badCandidates",
            "\"id\":\"g1\"",
            "\"id\":\"b1\"",
        ] {
            assert!(p.contains(w), "{w}");
        }
    }

    #[test]
    fn stage2_user_does_not_repeat_summary() {
        assert!(!build_stage2_user_prompt(&sample_profile()).contains("该玩家擅长野区控制"));
    }

    // ---- 逐字形状 ----

    #[test]
    fn stage2_system_joins_and_placeholders() {
        let p = sys2(&[], &[]);
        assert!(p.starts_with("你是 LOL 锐评命名师。"));
        assert!(p.contains("【风格摘要】\n该玩家擅长野区控制 + 高 KDA。\n\n【词库提示】（可采用、可创造新词、但避免下列旧梗 / 禁用词）\n(无)\n\n【禁用词】\n近期已用过：(无)\n永久禁用（俗套）：送葬人、carry王、演员王、送人头\n\n【输出严格 JSON】\n{"));
        assert!(p.ends_with("- 输出只放 JSON，不要外裹 markdown 代码块"));
        assert!(sys2(&["甲", "乙"], &["丙"]).contains("甲、乙\n\n【禁用词】\n近期已用过：丙\n"));
    }

    #[test]
    fn stage2_user_keeps_raw_key_order() {
        let mut p = sample_profile();
        p.good_raw =
            JsJson::parse(r#"[{"vibe":[],"id":"g1","10":"x","2":"y","threshold":4.50}]"#).unwrap();
        assert_eq!(
            build_stage2_user_prompt(&p),
            r#"{"goodCandidates":[{"2":"y","10":"x","vibe":[],"id":"g1","threshold":4.5}],"badCandidates":[{"id":"b1","metric":"streak","queueIds":[420,440],"direction":"loss","threshold":0,"countMin":3,"evidence":"近 3 场连败","vibe":["暮气"]}]}"#
        );
    }
}
