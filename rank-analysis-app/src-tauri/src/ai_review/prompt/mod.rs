//! # AI 复盘提示词（TS `matchDetail/critique.ts`、`prompts/*`、`scoredAttribution.ts`、`plainScore.ts`、`shared/recentProfile*`）

pub mod attribution;
pub mod plain_score;
pub mod profile;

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
