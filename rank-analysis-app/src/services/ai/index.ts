/**
 * AI 对外 API（类型再导出）：
 * - 单场战绩复盘已迁 Rust（命令 analyze_match_ai，前端见 useMatchAIAnalysis）
 * - 对局页局内 / 选人分析已迁 Rust（命令 analyze_game_ai，前端见 useGamingAIAnalysis）
 * - 对局搜索、标签建议、标签申诉已迁 Rust（parse_match_query / suggest_tags / request_label_rebuttal）
 */

export type {
  AIAnalysisResult,
  MatchDetailAnalysisMode,
  MatchDetailAnalysisOptions,
  StreamCallbacks
} from './types'
export type { AttributionResult, MatchAIState } from './matchDetail'
