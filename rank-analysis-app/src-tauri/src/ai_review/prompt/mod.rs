//! # AI 复盘提示词（TS `matchDetail/critique.ts`、`prompts/*`、`scoredAttribution.ts`、`plainScore.ts`、`shared/recentProfile*`）

pub mod attribution;
pub mod fact_card;
pub mod overview;
pub mod plain_score;
pub mod player;
pub mod profile;

use std::collections::HashMap;

use crate::match_analysis::timeline::ReviewMode;
use crate::match_analysis::{MatchSnapshot, SnapshotTimeline};
use attribution::Attribution;
use profile::RecentProfile;

/// Stage 2 系统提示词（TS `STAGE2_SYSTEM_PROMPT`）
pub const STAGE2_SYSTEM_PROMPT: &str =
    "你是 LOL 锐评写手，按用户给定的 markdown 模板输出，不要返回 JSON / 解释 / 前后缀。";

/// Stage 2 内置默认模型（远程配置 `matchCritique` 场景拉不到时用，TS `STAGE2_MODEL`）
pub const STAGE2_MODEL: &str = "deepseek-v4.1-flash-1017";

/// 整局 / 单人共用的输出用语规则（TS `STAGE2_PLAIN_LANGUAGE_RULE`）
pub const STAGE2_PLAIN_LANGUAGE_RULE: &str = concat!(
    "【输出用语（面向玩家，违反即废稿）】\n",
    "- 正文禁止出现任何英文字段名：damageShare、damageTakenShare、goldShare、killParticipation、teamRank、evidenceMetrics、mitigatingFactors、recentProfile、finalCall、label 等一律不许写。\n",
    "- 必须转成中文说法：damageShare → 伤害占比，goldShare → 经济占比，killParticipation → 参团率，damageTakenShare → 承伤占比；对位差写成「比对位少 7000 金币」「补刀比对位多 90」。\n",
    "- 材料里的推理过程（字段对不上、ID 与名字不符等）不要写进正文。"
);

/// 拼提示词需要的材料：快照、时间线段（TS `snapshot.timeline`）、participantId → 近期画像（缺 = TS `recentProfile: null`）
#[derive(Debug, Clone, Copy)]
pub struct PromptMaterial<'a> {
    pub snapshot: &'a MatchSnapshot,
    pub timeline: Option<&'a SnapshotTimeline>,
    pub profiles: &'a HashMap<i64, RecentProfile>,
}

/// 【词库提示】
pub fn vocab_hint(vocab: &[String]) -> String {
    if vocab.is_empty() {
        "【词库提示】\n本次无固定词库，自由发挥，但保持网感与梗感。".to_string()
    } else {
        format!("【词库提示】（可采用、可创造新词）\n{}", vocab.join("、"))
    }
}

/// Stage 2 user prompt（TS `buildCritiqueUserPrompt`）：单人模式且有目标 → 单人复盘，否则整局锐评
pub fn build_user_prompt(
    att: &Attribution,
    m: &PromptMaterial<'_>,
    mode: ReviewMode,
    participant_id: Option<i64>,
    vocab: &[String],
) -> String {
    match (mode, participant_id) {
        (ReviewMode::Player, Some(pid)) => player::build_player_prompt(att, m, pid, vocab, None),
        _ => overview::build_overview_prompt(att, m, vocab),
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use crate::match_analysis::input::LcuGame;
    use crate::match_analysis::scoring::baseline::ScoringData;
    use crate::match_analysis::test_support::{make_scoring_game, make_scoring_timeline};
    use crate::match_analysis::{analyze_with_data, from_lcu, Fixes, MatchAnalysis, NameTable};

    /// TS `buildMatchSnapshot(makeScoringGame(), undefined, tl ? makeScoringTimeline() : undefined)` + 评分（`Fixes::NONE`）
    pub(crate) fn scoring_analysis(with_timeline: bool, data: &ScoringData) -> MatchAnalysis {
        let game: LcuGame =
            serde_json::from_value(make_scoring_game()).expect("makeScoringGame 可解析");
        let mut input = from_lcu(&game, None, &NameTable::default(), game.queried_puuid());
        if with_timeline {
            // 同 TS：时间线已是 LCU participantId，不经 remap
            input.timeline = Some(make_scoring_timeline());
        }
        analyze_with_data(&input, Fixes::NONE, data)
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::scoring_analysis;
    use super::*;
    use crate::ai_review::prompt::attribution::{
        build_scored_attribution, EvidenceMetric, ScorePart, Verdict,
    };
    use crate::ai_review::prompt::plain_score::ScoreLevel;
    use crate::match_analysis::lane_facts::VsLaneOpponent;
    use crate::match_analysis::mode::classify_mode;
    use crate::match_analysis::position::TeamPosition;
    use crate::match_analysis::scoring::baseline::ScoringData;
    use crate::match_analysis::scoring::labels::VerdictLabel;
    use crate::match_analysis::scoring::sub_scores::SubScoreKey;
    use crate::match_analysis::snapshot::{MultiKills, SnapshotPlayer};
    use crate::match_analysis::timeline::team_context::PlayerTeamContext;
    use crate::match_analysis::timeline::{CardKind, TimelineCard};
    use crate::match_analysis::{
        build_snapshot, from_lcu, MatchSnapshot, NameTable, SnapshotTimeline,
    };
    use serde_json::{json, Value};
    use std::collections::{BTreeMap, HashMap};

    fn no_profiles() -> HashMap<i64, RecentProfile> {
        HashMap::new()
    }

    fn mat<'a>(
        s: &'a MatchSnapshot,
        t: Option<&'a SnapshotTimeline>,
        p: &'a HashMap<i64, RecentProfile>,
    ) -> PromptMaterial<'a> {
        PromptMaterial {
            snapshot: s,
            timeline: t,
            profiles: p,
        }
    }

    fn vocab(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    // ═════ 7 份无时间线快照（noTimelineBaseline.spec.ts.snap，逐字） ═════

    const SNAP: &str = include_str!(
        "../../../../src/services/ai/matchDetail/__tests__/__snapshots__/noTimelineBaseline.spec.ts.snap"
    );

    /// 取 vitest 快照：`exports[\`<名>\`] = \`\n"<内容>"\n\`;`，反转义模板字符串里的 `\\` `\`` `\$`
    fn snap(name: &str) -> String {
        // 提示词本身不含 CR；Windows 检出（autocrlf）会把 .snap 换成 CRLF，先还原
        let snap_src = SNAP.replace("\r\n", "\n");
        let key = format!("exports[`无时间线 prompt 逐字基线（d4a10c7） > {name}`] = `\n\"");
        let start = snap_src
            .find(&key)
            .unwrap_or_else(|| panic!("快照缺 {name}"))
            + key.len();
        let end = start + snap_src[start..].find("\"\n`;").expect("快照结尾");
        let mut out = String::new();
        let mut chars = snap_src[start..end].chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    /// TS spec 的 `makeGame`：1-5 蓝方胜、按上野中下辅；`no_positions` 模拟大乱斗战绩不带分路
    fn make_game(queue_id: i64, game_mode: &str, map_id: i64, no_positions: bool) -> Value {
        const POS: [&str; 5] = ["TOP", "JUNGLE", "MIDDLE", "BOTTOM", "UTILITY"];
        let participants: Vec<Value> = (1..=10_i64)
            .map(|id| {
                let pos = POS[((id - 1) % 5) as usize];
                json!({
                    "participantId": id, "teamId": if id <= 5 { 100 } else { 200 }, "championId": id,
                    "spell1Id": 4, "spell2Id": if id % 2 == 1 { 11 } else { 7 },
                    "teamPosition": if no_positions { "" } else { pos },
                    "stats": {
                        "win": id <= 5, "kills": (id * 3) % 11, "deaths": (id * 5) % 9, "assists": (id * 7) % 13,
                        "totalDamageDealtToChampions": 9000 + id * 1700, "totalDamageTaken": 12000 + id * 900,
                        "goldEarned": 8000 + id * 600,
                        "totalMinionsKilled": if pos == "JUNGLE" || pos == "UTILITY" { 30 } else { 140 + id * 5 },
                        "neutralMinionsKilled": if pos == "JUNGLE" { 120 } else { 4 },
                        "totalHeal": 500 + id * 100, "damageDealtToTurrets": id * 400, "perk0": 8005, "perkSubStyle": 8200,
                        "playerAugment1": 0, "playerAugment2": 0, "playerAugment3": 0, "playerAugment4": 0, "playerAugment5": 0, "playerAugment6": 0,
                        "item0": 1001, "item1": 3031, "item2": 0, "item3": 0, "item4": 0, "item5": 0, "item6": 3340,
                        "doubleKills": if id % 3 == 0 { 1 } else { 0 }, "tripleKills": 0, "quadraKills": 0, "pentaKills": 0,
                        "visionScore": 10 + id * 2, "sightWardsBoughtInGame": 0, "visionWardsBoughtInGame": id % 4
                    },
                    "timeline": { "lane": if no_positions { "NONE" } else { pos }, "role": "NONE" }
                })
            })
            .collect();
        let identities: Vec<Value> = (1..=10_i64)
            .map(|id| json!({ "participantId": id, "player": { "gameName": format!("玩家{id}"), "tagLine": "0000", "puuid": format!("puuid-{id}") } }))
            .collect();
        json!({ "gameId": 4242, "queueName": "测试队列", "gameDuration": 1830, "queueId": queue_id, "gameMode": game_mode, "mapId": map_id, "participants": participants, "participantIdentities": identities })
    }

    fn baseline_snapshot(
        queue_id: i64,
        mode: &str,
        map_id: i64,
        no_positions: bool,
    ) -> MatchSnapshot {
        let game: crate::match_analysis::input::LcuGame =
            serde_json::from_value(make_game(queue_id, mode, map_id, no_positions)).unwrap();
        build_snapshot(&from_lcu(
            &game,
            None,
            &NameTable::default(),
            game.queried_puuid(),
        ))
    }

    fn baseline_attribution() -> Attribution {
        let verdicts = [4_i64, 2, 9, 7]
            .into_iter()
            .map(|id| Verdict {
                participant_id: id,
                name: format!("玩家{id}#0000"),
                label: if id <= 5 {
                    VerdictLabel::Tried
                } else {
                    VerdictLabel::Crime
                },
                evidence_metrics: vec![
                    EvidenceMetric {
                        metric: "kda".into(),
                        value: 2.5,
                        team_rank: Some(1),
                        note: None,
                        card_id: None,
                    },
                    EvidenceMetric {
                        metric: "damageShare".into(),
                        value: 28.0,
                        team_rank: None,
                        note: None,
                        card_id: None,
                    },
                    EvidenceMetric {
                        metric: "killParticipation".into(),
                        value: 61.0,
                        team_rank: None,
                        note: None,
                        card_id: None,
                    },
                ],
                mitigating_factors: vec![],
                final_call: if id <= 5 {
                    "输出拉满"
                } else {
                    "关键团送头"
                }
                .into(),
                champion: None,
                team_position: None,
                team_result: None,
            })
            .collect();
        Attribution {
            win_reason: "蓝方中期团战连胜滚起经济".into(),
            verdicts,
            scores: None,
        }
    }

    #[test]
    fn baseline_overview_prompts_match_snapshots() {
        let att = baseline_attribution();
        let ranked = baseline_snapshot(420, "CLASSIC", 11, false);
        let aram = baseline_snapshot(450, "ARAM", 12, true);
        let p = no_profiles();
        let v = vocab(&["提款机", "战神"]);
        assert_eq!(
            overview::build_overview_prompt(&att, &mat(&ranked, None, &p), &v),
            snap("stage2 overview prompt 1")
        );
        assert_eq!(
            overview::build_overview_prompt(&att, &mat(&aram, None, &p), &[]),
            snap("stage2 overview prompt 2")
        );
        assert_eq!(
            build_user_prompt(
                &att,
                &mat(&ranked, None, &p),
                ReviewMode::Overview,
                None,
                &v
            ),
            snap("stage2 overview prompt 3")
        );
    }

    #[test]
    fn baseline_player_prompts_match_snapshots() {
        let att = baseline_attribution();
        let ranked = baseline_snapshot(420, "CLASSIC", 11, false);
        let aram = baseline_snapshot(450, "ARAM", 12, true);
        let p = no_profiles();
        let v = vocab(&["提款机", "战神"]);
        assert_eq!(
            player::build_player_prompt(&att, &mat(&ranked, None, &p), 4, &v, None),
            snap("stage2 player prompt: with lane opponent 1")
        );
        assert_eq!(
            build_user_prompt(
                &att,
                &mat(&ranked, None, &p),
                ReviewMode::Player,
                Some(4),
                &[]
            ),
            snap("stage2 player prompt: with lane opponent 2")
        );
        assert_eq!(
            player::build_player_prompt(&att, &mat(&aram, None, &p), 3, &v, None),
            snap("stage2 player prompt: without lane opponent 1")
        );
        let no_opp = player::build_player_prompt(&att, &mat(&aram, None, &p), 4, &[], None);
        assert!(no_opp.contains("无同位对位数据（该模式无分路概念"));
        assert_eq!(
            no_opp,
            snap("stage2 player prompt: without lane opponent 2")
        );
    }

    // ═════ 共用构造（TS 手搓快照的 Rust 等价物，见计划决定 20） ═════

    fn base_snapshot(queue_id: i64, game_mode: &str) -> MatchSnapshot {
        let mut s = scoring_analysis(false, &ScoringData::default()).snapshot;
        s.players.clear();
        s.teams.clear();
        s.mode_context = classify_mode(queue_id, game_mode);
        s
    }

    fn base_player() -> SnapshotPlayer {
        scoring_analysis(false, &ScoringData::default())
            .snapshot
            .players[0]
            .clone()
    }

    fn make_player(
        pid: i64,
        team: i64,
        name: &str,
        champion: &str,
        pos: TeamPosition,
        win: bool,
    ) -> SnapshotPlayer {
        SnapshotPlayer {
            participant_id: pid,
            team_id: team,
            name: name.into(),
            champion: champion.into(),
            team_position: pos,
            win,
            is_me: false,
            kda: 3.0,
            kills: 5,
            deaths: 3,
            assists: 7,
            gold: 12000,
            cs: 180,
            damage: 20000,
            taken: 15000,
            heal: 2000,
            turret_damage: 3000,
            damage_share: 25.0,
            damage_taken_share: 20.0,
            gold_share: 21.0,
            kill_participation: 60.0,
            dpm: 660.0,
            gpm: 400.0,
            csm: 6.0,
            ward_score: Some(20),
            multi_kills: MultiKills {
                double: 1,
                triple: 1,
                quadra: 0,
                penta: 0,
            },
            vs_lane_opponent: None,
            ..base_player()
        }
    }

    fn verdict(pid: i64, name: &str, label: VerdictLabel) -> Verdict {
        Verdict {
            participant_id: pid,
            name: name.into(),
            label,
            evidence_metrics: vec![
                EvidenceMetric {
                    metric: "kda".into(),
                    value: 5.2,
                    team_rank: None,
                    note: None,
                    card_id: None,
                },
                EvidenceMetric {
                    metric: "damageShare".into(),
                    value: 32.0,
                    team_rank: None,
                    note: None,
                    card_id: None,
                },
                EvidenceMetric {
                    metric: "killParticipation".into(),
                    value: 75.0,
                    team_rank: None,
                    note: None,
                    card_id: None,
                },
            ],
            mitigating_factors: vec![],
            final_call: "伤害 32%，参团 75%，扛起整局".into(),
            champion: None,
            team_position: None,
            team_result: None,
        }
    }

    fn att(win_reason: &str, verdicts: Vec<Verdict>) -> Attribution {
        Attribution {
            win_reason: win_reason.into(),
            verdicts,
            scores: None,
        }
    }

    // ═════ critique.spec.ts ═════

    #[test]
    fn user_prompt_routes_by_mode_and_participant() {
        let mut s = base_snapshot(420, "CLASSIC");
        s.players.push(make_player(
            1,
            100,
            "A",
            "英雄1",
            TeamPosition::Jungle,
            true,
        ));
        let a = att("蓝方运营碾压", vec![verdict(1, "A", VerdictLabel::Tried)]);
        let p = no_profiles();
        let m = mat(&s, None, &p);
        let o = build_user_prompt(&a, &m, ReviewMode::Overview, None, &[]);
        assert!(o.contains("## 一句话定论") && o.contains("蓝方运营碾压"));
        let pl = build_user_prompt(&a, &m, ReviewMode::Player, Some(1), &[]);
        assert!(pl.contains("【目标玩家】") && pl.contains("## 一句话定档"));
        assert!(build_user_prompt(&a, &m, ReviewMode::Player, None, &[]).contains("## 一句话定论"));
        let v = build_user_prompt(
            &a,
            &m,
            ReviewMode::Overview,
            None,
            &vocab(&["抽象", "0换4"]),
        );
        assert!(v.contains("抽象") && v.contains("0换4"));
    }

    // ═════ prompts.spec.ts（整局） ═════

    #[test]
    fn overview_hard_rules_and_template() {
        let s = base_snapshot(420, "CLASSIC");
        let p = no_profiles();
        let a = att(
            "蓝方运营优势滚雪球",
            vec![verdict(1, "测试玩家", VerdictLabel::Tried)],
        );
        let o = overview::build_overview_prompt(&a, &mat(&s, None, &p), &[]);
        for needle in [
            "过程性行为叙事",
            "timeline",
            "措辞立场必须与 label 一致",
            "受害者",
            "名册没给分路的玩家",
            &s.mode_context.description,
            "蓝方运营优势滚雪球",
            "测试玩家",
            "## 一句话定论",
            "## 谁尽力了",
            "## 谁要背锅",
            "## 谁被打爆",
            "## 关键证据",
            "辱骂",
            "地域黑",
            "人身攻击",
            "尽力 →「谁尽力了」",
            "犯罪/缚地灵 →「谁要背锅」",
            "被爆/被连累 →「谁被打爆 / 被连累」",
            "只能出现在自己 label 对应的那一个章节",
            "只能照抄【玩家名册】",
            "数据性比较",
            "禁止推荐或点评具体装备",
        ] {
            assert!(o.contains(needle), "{needle}");
        }
        assert!(o.contains("自由发挥") || o.contains("无固定词库"));
        assert!(!o.contains("本模式无分路"));
        let v = overview::build_overview_prompt(
            &a,
            &mat(&s, None, &p),
            &vocab(&["抽象", "丝血反杀", "0换4"]),
        );
        assert!(v.contains("抽象") && v.contains("丝血反杀") && v.contains("0换4"));
        let aram = base_snapshot(450, "ARAM");
        assert!(
            overview::build_overview_prompt(&a, &mat(&aram, None, &p), &[])
                .contains("本模式无分路")
        );
    }

    #[test]
    fn roster_line_writes_lane_diff_direction_words() {
        let mut s = base_snapshot(420, "CLASSIC");
        let mut pl = base_player();
        pl.participant_id = 7;
        pl.vs_lane_opponent = Some(VsLaneOpponent {
            opponent_name: "x".into(),
            opponent_champion: "盲僧".into(),
            gold_diff: -1885,
            cs_diff: 0,
            kda_diff: 0.0,
            kills_diff: 0,
            deaths_diff: 0,
            damage_share_diff: -7.6,
        });
        s.players.push(pl);
        let p = no_profiles();
        let a = att("x", vec![verdict(7, "Muggle丶", VerdictLabel::Tried)]);
        assert!(overview::build_overview_prompt(&a, &mat(&s, None, &p), &[])
            .contains("｜终局对位盲僧：经济落后 1885、补刀持平、伤害占比落后 7.6%"));
    }

    #[test]
    fn roster_uses_backfilled_fields_and_omits_empty_position() {
        let s = base_snapshot(420, "CLASSIC");
        let p = no_profiles();
        let mut a1 = verdict(1, "幽默的二次元", VerdictLabel::Tried);
        a1.champion = Some("赏金猎人".into());
        a1.team_position = Some("BOTTOM".into());
        a1.team_result = Some("胜方".into());
        let mut a2 = verdict(8, "天神下凡来撸", VerdictLabel::Dragged);
        a2.champion = Some("天神下凡英雄".into());
        a2.team_position = Some("JUNGLE".into());
        a2.team_result = Some("败方".into());
        let o = overview::build_overview_prompt(
            &att("下路碾压", vec![a1, a2]),
            &mat(&s, None, &p),
            &[],
        );
        assert!(o.contains("【玩家名册】"));
        assert!(o.contains("幽默的二次元｜赏金猎人｜下路｜胜方｜尽力"));
        assert!(o.contains("天神下凡来撸｜天神下凡英雄｜打野｜败方｜被连累"));
        let mut a3 = verdict(1, "大乱斗玩家", VerdictLabel::Normal);
        a3.champion = Some("光辉女郎".into());
        a3.team_position = Some(String::new());
        a3.team_result = Some("胜方".into());
        assert!(
            overview::build_overview_prompt(&att("x", vec![a3]), &mat(&s, None, &p), &[])
                .contains("大乱斗玩家｜光辉女郎｜胜方｜正常")
        );
    }

    // ═════ stage2Player.spec.ts ═════

    fn target() -> SnapshotPlayer {
        make_player(
            4,
            100,
            "幽默的二次元#12510",
            "赏金猎人",
            TeamPosition::Bottom,
            true,
        )
    }

    fn lane_opp() -> SnapshotPlayer {
        make_player(9, 200, "对面AD#1", "虚空之女", TeamPosition::Bottom, false)
    }

    fn player_snapshot(players: Vec<SnapshotPlayer>) -> MatchSnapshot {
        let mut s = base_snapshot(420, "CLASSIC");
        s.players = players;
        s
    }

    fn player_att() -> Attribution {
        let mut v = verdict(4, "幽默的二次元#12510", VerdictLabel::Tried);
        v.champion = Some("赏金猎人".into());
        v.team_position = Some("BOTTOM".into());
        v.team_result = Some("胜方".into());
        v.final_call = "下路核心".into();
        att("下路碾压", vec![v])
    }

    fn pp(players: Vec<SnapshotPlayer>, pid: i64) -> String {
        let s = player_snapshot(players);
        let p = no_profiles();
        player::build_player_prompt(&player_att(), &mat(&s, None, &p), pid, &[], None)
    }

    #[test]
    fn player_prompt_blocks_and_rules() {
        let p = pp(vec![target(), lane_opp()], 4);
        for needle in [
            "【目标玩家】",
            "幽默的二次元#12510",
            "赏金猎人",
            "三杀 1 次",
            "- 赏金猎人 战绩：5 杀 / 3 死 / 7 助攻",
            "【对位玩家】",
            "虚空之女",
            "【整局归因中的判定】",
            "尽力",
            "## 一句话定档",
            "## 数据面板解读",
            "## 对位对比",
            "## 责任归因",
            "## 改进建议",
            "不能编造新数字",
            "只能照抄材料",
            "禁止推荐或点评具体装备",
            "击杀归属",
            "null 表示无数据",
            "过程行为",
            "timeline",
            "是打野时补刀低",
            "禁止出现任何英文字段名",
        ] {
            assert!(p.contains(needle), "{needle}");
        }
        assert!(!p.contains("roleBenchmark"));
        assert!(pp(vec![target()], 4).contains("无同位对位数据"));
        assert!(pp(vec![target(), lane_opp()], 9).contains("该玩家未被列入整局归因"));
    }

    #[test]
    fn player_prompt_marks_opponent_numbers_and_team_block() {
        let mut t = target();
        t.vs_lane_opponent = Some(VsLaneOpponent {
            opponent_name: "对面AD#1".into(),
            opponent_champion: "虚空之女".into(),
            gold_diff: 3500,
            cs_diff: -10,
            kda_diff: 0.0,
            kills_diff: 2,
            deaths_diff: -1,
            damage_share_diff: 4.5,
        });
        let p = pp(vec![t, lane_opp()], 4);
        for needle in [
            "这里的数字属于对位玩家",
            "- 虚空之女 经济：12000 金币",
            "【对位对比",
            "【双方队伍】",
            "每个数字只能写在它的主人名下",
        ] {
            assert!(p.contains(needle), "{needle}");
        }
        assert!(!p.contains("【对位差】"));
    }

    #[test]
    fn lane_compare_precomputes_direction_and_diff() {
        let me = SnapshotPlayer {
            damage_share: 30.2,
            gold_share: 27.7,
            kda: 2.67,
            csm: 7.1,
            ..target()
        };
        let opp = SnapshotPlayer {
            damage_share: 13.8,
            gold_share: 20.1,
            kda: 1.78,
            csm: 6.4,
            ..lane_opp()
        };
        let p = pp(vec![me.clone(), opp.clone()], 4);
        for needle in [
            "【对位对比（系统已算好，照抄结论，禁止自行比较大小）】",
            "伤害占比 30.2% vs 13.8%：高 16.4 个百分点",
            "经济占比 27.7% vs 20.1%：高 7.6 个百分点",
            "KDA 2.67 vs 1.78：高 0.89",
            "每分钟补刀 7.1 vs 6.4：高 0.7",
            "「对位对比」一节只能照抄",
        ] {
            assert!(p.contains(needle), "{needle}");
        }
        let same = SnapshotPlayer { kda: 2.66, ..opp };
        let p = pp(vec![me.clone(), same], 9);
        assert!(p.contains("伤害占比 13.8% vs 30.2%：低 16.4 个百分点"));
        assert!(p.contains("KDA 2.66 vs 2.67：持平"));
        let p = pp(vec![me], 4);
        assert!(!p.contains("【对位对比（系统已算好") && p.contains("无同位对位数据"));
    }

    // ═════ stage2Scores.spec.ts ═════

    const NO_SCORE_RULE: &str = "禁止写任何分数、分位、标准差、z 值（如“总分 -0.2”“P30”“对线 -1.9”）；只能用材料里的等级词和具体数据。";
    const ROLE_RULE: &str = "分路只能照抄材料里的位置，禁止写别的位置。";
    const DEATH_RULE: &str = "阵亡的责任只能按材料里的分类转述：标“自身问题”的不得说成被连累。";

    fn raw_score(s: &str) -> bool {
        regex::Regex::new(
            r"总分|分项分|P[0-9]0~P[0-9]0|低于 P10|高于 P90|标准差为单位|单位为基准标准差",
        )
        .unwrap()
        .is_match(s)
    }

    #[test]
    fn scored_prompts_render_score_block_without_raw_scores() {
        let an = scoring_analysis(false, &ScoringData::default());
        let a = build_scored_attribution(&an, &ScoringData::default());
        let p = no_profiles();
        let m = mat(&an.snapshot, None, &p);
        let o = overview::build_overview_prompt(&a, &m, &[]);
        assert!(o.contains("【表现评估】"));
        for v in &a.verdicts {
            let role = &a.scores.as_ref().unwrap()[&v.participant_id].role;
            assert!(o.contains(&format!(
                "- {role}｜{}｜{}｜整体：大约处于同位置玩家的",
                v.name,
                attribution::label_str(v.label)
            )));
        }
        for r in [NO_SCORE_RULE, ROLE_RULE, DEATH_RULE] {
            assert!(o.contains(r));
        }
        assert!(!o.contains("\"scores\""));
        assert!(o.contains("finalCall 是系统按标签生成的结论骨架"));
        assert!(!raw_score(&o.replace(NO_SCORE_RULE, "")));
        for pl in &an.snapshot.players {
            assert!(!raw_score(
                &player::build_player_prompt(&a, &m, pl.participant_id, &[], None)
                    .replace(NO_SCORE_RULE, "")
            ));
        }
        let outsider = an
            .snapshot
            .players
            .iter()
            .find(|p| {
                !a.verdicts
                    .iter()
                    .any(|v| v.participant_id == p.participant_id)
            })
            .unwrap();
        let pr = player::build_player_prompt(&a, &m, outsider.participant_id, &[], None);
        assert!(pr.contains(&format!("｜{}｜", outsider.name)));
        assert!(pr.contains("必须与【表现评估】的 label 立场一致"));
        for r in [NO_SCORE_RULE, ROLE_RULE, DEATH_RULE] {
            assert!(pr.contains(r));
        }
    }

    #[test]
    fn no_scores_means_no_score_block_or_rules() {
        let an = scoring_analysis(false, &ScoringData::default());
        let a = build_scored_attribution(&an, &ScoringData::default());
        let bare = Attribution { scores: None, ..a };
        let p = no_profiles();
        let m = mat(&an.snapshot, None, &p);
        for pr in [
            overview::build_overview_prompt(&bare, &m, &[]),
            player::build_player_prompt(&bare, &m, 1, &[], None),
        ] {
            assert!(
                !pr.contains("【表现评估】")
                    && !pr.contains(NO_SCORE_RULE)
                    && !pr.contains(DEATH_RULE)
            );
        }
    }

    #[test]
    fn dragged_player_gets_weaknesses_in_both_prompts() {
        let an = scoring_analysis(false, &ScoringData::default());
        let mut a = build_scored_attribution(&an, &ScoringData::default());
        let pid = a.verdicts[0].participant_id;
        a.verdicts[0].label = VerdictLabel::Dragged;
        let scores = a.scores.as_mut().unwrap();
        let b = scores.get_mut(&pid).unwrap();
        b.label = VerdictLabel::Dragged;
        b.parts = vec![
            ScorePart {
                key: SubScoreKey::Lane,
                cn: "对线".into(),
                value: -1.8,
                level: ScoreLevel::FarBehind,
                stats: vec!["14 分钟对位经济落后 1209".into()],
            },
            ScorePart {
                key: SubScoreKey::Teamfight,
                cn: "团战".into(),
                value: 1.2,
                level: ScoreLevel::Ahead,
                stats: vec![],
            },
        ];
        let p = no_profiles();
        let m = mat(&an.snapshot, None, &p);
        let o = overview::build_overview_prompt(&a, &m, &[]);
        assert!(o.contains("  短板：对线大幅落后（14 分钟对位经济落后 1209）"));
        assert!(o.contains("被连累玩家在惋惜之外必须点出"));
        let pr = player::build_player_prompt(&a, &m, pid, &[], None);
        assert!(pr.contains("  短板：对线大幅落后（14 分钟对位经济落后 1209）"));
        assert!(pr.contains("label 为被连累时「责任归因」与「改进建议」必须点出"));
    }

    // ═════ timelineStage2.spec.ts（提示词部分） ═════

    fn tl_cards() -> Vec<TimelineCard> {
        vec![
            TimelineCard {
                id: "T1".into(),
                kind: CardKind::Turn,
                subjects: vec![],
                minute: 18.0,
                text: "18:00-20:00 经济转折".into(),
                numbers: vec![18.0, 0.0, 20.0],
                weight: 3.0,
            },
            TimelineCard {
                id: "D2".into(),
                kind: CardKind::Death,
                subjects: vec![4, 7],
                minute: 14.5,
                text: "14:32 卡莎 死于小龙坑".into(),
                numbers: vec![14.0, 32.0],
                weight: 3.0,
            },
        ]
    }

    fn tl(ctx: &[(i64, Option<i64>, i64, i64)]) -> SnapshotTimeline {
        SnapshotTimeline {
            cards: tl_cards(),
            team_context: ctx
                .iter()
                .map(|(pid, lane, d, after)| {
                    (
                        *pid,
                        PlayerTeamContext {
                            lane_gold_diff14: *lane,
                            deaths: *d,
                            deaths_after_teammates_down: *after,
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>(),
            deaths: vec![],
            metrics: BTreeMap::new(),
        }
    }

    fn tl_snapshot(has_lanes: bool, players: Vec<SnapshotPlayer>) -> MatchSnapshot {
        let mut s = base_snapshot(420, "CLASSIC");
        s.mode_context.description = "排位".into();
        s.mode_context.has_lanes = has_lanes;
        s.players = players;
        s
    }

    const BRACKET_RULE: &str = "禁止发明任何别的方括号标记（如 [TS]）";

    #[test]
    fn timeline_prompts_swap_rules_and_list_cards() {
        let s = tl_snapshot(
            true,
            vec![make_player(
                4,
                100,
                "玩家4",
                "卡莎",
                TeamPosition::Bottom,
                false,
            )],
        );
        let p = no_profiles();
        let a = att("x", vec![]);
        assert!(overview::build_overview_prompt(&a, &mat(&s, None, &p), &[])
            .contains("**禁止过程性行为叙事**"));
        let t = tl(&[]);
        let o = overview::build_overview_prompt(&a, &mat(&s, Some(&t), &p), &[]);
        assert!(
            o.contains("[T1] 18:00-20:00 经济转折")
                && o.contains("**过程性描述必须带卡片编号**")
                && o.contains(BRACKET_RULE)
        );
        assert!(
            !o.contains("**禁止过程性行为叙事**") && !o.contains("TS 算好") && !o.contains("TS 从")
        );
        assert!(
            !player::build_player_prompt(&a, &mat(&s, None, &p), 4, &[], None)
                .contains("## 关键时刻")
        );
        let pr = player::build_player_prompt(
            &a,
            &mat(&s, Some(&t), &p),
            4,
            &[],
            Some("0:10 击杀 原始行"),
        );
        for needle in [
            "## 关键时刻",
            BRACKET_RULE,
            "[D2] 14:32 卡莎 死于小龙坑",
            "[T1] 18:00-20:00 经济转折",
            "【本人关键时刻原始事件】",
            "0:10 击杀 原始行",
        ] {
            assert!(pr.contains(needle), "{needle}");
        }
    }

    fn mate(
        pid: i64,
        name: &str,
        champ: &str,
        pos: TeamPosition,
        kda: (i64, i64, i64),
        gold_share: f64,
    ) -> SnapshotPlayer {
        SnapshotPlayer {
            kills: kda.0,
            deaths: kda.1,
            assists: kda.2,
            gold_share,
            ..make_player(pid, 100, name, champ, pos, false)
        }
    }

    fn team_players() -> Vec<SnapshotPlayer> {
        vec![
            mate(4, "玩家4", "卡莎", TeamPosition::Bottom, (2, 6, 3), 18.5),
            mate(1, "队友甲", "剑魔", TeamPosition::Top, (1, 8, 2), 15.2),
            mate(3, "队友丙", "发条", TeamPosition::Middle, (5, 2, 4), 22.0),
            mate(2, "队友乙", "盲僧", TeamPosition::Jungle, (3, 4, 6), 19.0),
            SnapshotPlayer {
                team_id: 200,
                ..mate(7, "敌人", "妖姬", TeamPosition::Bottom, (1, 1, 1), 20.0)
            },
        ]
    }

    const CTX: [(i64, Option<i64>, i64, i64); 5] = [
        (1, Some(-2100), 8, 1),
        (2, Some(300), 4, 0),
        (3, Some(-1500), 2, 0),
        (4, None, 6, 4),
        (7, Some(900), 1, 0),
    ];

    fn team_prompt(has_lanes: bool, ctx: &[(i64, Option<i64>, i64, i64)]) -> String {
        let s = tl_snapshot(has_lanes, team_players());
        let t = tl(ctx);
        let p = no_profiles();
        let mut v = verdict(1, "队友甲", VerdictLabel::Crime);
        v.evidence_metrics.clear();
        v.final_call = "y".into();
        player::build_player_prompt(&att("x", vec![v]), &mat(&s, Some(&t), &p), 4, &[], None)
    }

    fn with(
        ctx: &[(i64, Option<i64>, i64, i64)],
        pid: i64,
        f: impl Fn(&mut (i64, Option<i64>, i64, i64)),
    ) -> Vec<(i64, Option<i64>, i64, i64)> {
        let mut c = ctx.to_vec();
        for e in c.iter_mut().filter(|e| e.0 == pid) {
            f(e);
        }
        c
    }

    #[test]
    fn teammates_sorted_with_lane_text_and_labels() {
        let p = team_prompt(true, &CTX);
        assert!(p.contains("【队友状况】（系统预先算好的事实）"));
        let lines: Vec<&str> = p
            .lines()
            .filter(|l| {
                l.starts_with("- 队友甲") || l.starts_with("- 队友乙") || l.starts_with("- 队友丙")
            })
            .collect();
        assert_eq!(lines, [
            "- 队友甲｜剑魔｜TOP｜KDA 1/8/2｜经济占比 15.2%｜整局判定 犯罪｜14分钟对位经济落后 2100",
            "- 队友乙｜盲僧｜JUNGLE｜KDA 3/4/6｜经济占比 19%｜14分钟对位经济领先 300",
            "- 队友丙｜发条｜MIDDLE｜KDA 5/2/4｜经济占比 22%｜14分钟对位经济落后 1500",
        ]);
        assert!(!p.contains("- 敌人"));
    }

    #[test]
    fn lane_gold_written_as_words_not_signed_numbers() {
        let c = with(
            &with(&with(&CTX, 1, |e| e.1 = Some(2283)), 2, |e| e.1 = Some(0)),
            3,
            |e| e.1 = Some(-103),
        );
        let p = team_prompt(true, &c);
        assert!(
            p.contains("14分钟对位经济领先 2283")
                && p.contains("14分钟与对位经济持平")
                && p.contains("14分钟对位经济落后 103")
        );
        assert!(!p.contains("经济差") && !p.contains("+2283") && !p.contains("-103"));
    }

    #[test]
    fn no_lanes_omits_position_and_diff() {
        let p = team_prompt(false, &CTX);
        assert!(p.contains("- 队友甲｜剑魔｜KDA 1/8/2｜经济占比 15.2%｜整局判定 犯罪"));
        assert!(
            !p.contains("死亡 ")
                && !p.contains("14分钟")
                && !p.contains("MIDDLE")
                && !p.contains("队友中")
        );
    }

    #[test]
    fn team_situation_counts_and_strict_laggards() {
        let p = team_prompt(true, &CTX);
        for needle in [
            "【团队处境】",
            "- 你阵亡 6 次，其中 4 次发生在 ≥2 名队友已先阵亡（30 秒内）之后",
            "- 队友中 1 人 14 分钟对线落后超过 1500 经济：队友甲（落后 2100）",
            "（必须引用【团队处境】里的至少一个数字）",
            "「责任归因」必须结合【队友状况】与【团队处境】",
        ] {
            assert!(p.contains(needle), "{needle}");
        }
        let p = team_prompt(true, &with(&CTX, 4, |e| e.2 = 9));
        assert!(p.contains("- 你阵亡 6 次，其中 4 次") && !p.contains("你阵亡 9 次"));
        let no_mine: Vec<_> = CTX.iter().copied().filter(|e| e.0 != 4).collect();
        let p = team_prompt(true, &no_mine);
        assert!(
            !p.contains("【团队处境】")
                && !p.contains("必须结合【队友状况】与【团队处境】")
                && !p.contains("必须引用【团队处境】")
        );
        let p = team_prompt(true, &with(&CTX, 1, |e| e.1 = Some(-100)));
        assert!(p.contains("【团队处境】") && !p.contains("队友中"));
    }

    #[test]
    fn nothing_added_without_timeline_and_overview_untouched() {
        let s = tl_snapshot(true, team_players());
        let p = no_profiles();
        let mut v = verdict(1, "队友甲", VerdictLabel::Crime);
        v.evidence_metrics.clear();
        let a = att("x", vec![v]);
        let pr = player::build_player_prompt(&a, &mat(&s, None, &p), 4, &[], None);
        assert!(
            !pr.contains("【队友状况】")
                && !pr.contains("【团队处境】")
                && !pr.contains("必须引用【团队处境】")
        );
        let t = tl(&CTX);
        let o = overview::build_overview_prompt(&a, &mat(&s, Some(&t), &p), &[]);
        assert!(!o.contains("【队友状况】") && !o.contains("【团队处境】"));
    }

    // ═════ 事实卡的近期画像分支 ═════

    #[test]
    fn profile_text_covers_each_branch() {
        use crate::ai_review::prompt::profile::{build_recent_profile, RecentGameRaw};
        assert_eq!(
            fact_card::profile_text(None),
            "无数据（禁止评价熟练度与是否补位）"
        );
        let g = |pos: &str, c: i64, w: bool| RecentGameRaw {
            team_position: pos.into(),
            champion_id: c,
            win: w,
            kills: 5,
            deaths: 3,
            assists: 7,
        };
        let games: Vec<RecentGameRaw> =
            [vec![g("JUNGLE", 64, true); 3], vec![g("TOP", 86, false); 2]].concat();
        let mut rp = build_recent_profile("TOP", Some(64), &games, &NameTable::default());
        rp.note = Some("[拉黑] 演员".into());
        // 打野 3/5 → 主玩打野；本局 TOP 占 0.4：不 < 0.4 → 非补位；本英雄 3/5 > 0.5 → 绝活；每局 KDA (5+7)/3 = 4
        assert_eq!(fact_card::profile_text(Some(&rp)), "主玩打野；本局非补位；本英雄近期 3 场、胜率 100%（绝活）；近期胜率 60%、近期 KDA 4；近期 3 连胜；使用者备注（主观，仅供参考）：[拉黑] 演员");
        let empty = build_recent_profile("TOP", Some(1), &[], &NameTable::default());
        assert_eq!(
            fact_card::profile_text(Some(&empty)),
            "主玩位置不固定；本局非补位；近期胜率 0%、近期 KDA 0"
        );
    }
}
