/**
 * AI 对外 API（类型与流式请求再导出）：
 * - 单场战绩复盘已迁 Rust（命令 analyze_match_ai，前端见 useMatchAIAnalysis）
 * - 对局页局内 / 选人分析已迁 Rust（命令 analyze_game_ai，前端见 useGamingAIAnalysis）
 * - 对局搜索 / 标签建议仍走 requestAIContentStream（3c-2 迁移）
 */

export type {
  AIAnalysisResult,
  MatchDetailAnalysisMode,
  MatchDetailAnalysisOptions,
  StreamCallbacks
} from './types'
export { requestAIContentStream } from './stream'
export type { AttributionResult, MatchAIState } from './matchDetail'
