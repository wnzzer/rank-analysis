/**
 * matchDetail 模块对外门面。
 *
 * AI 复盘的编排（快照 → 归因 → 提示词 → 缓存 → 流式 → 清洗）已迁到 Rust（ai_review::run_review，
 * 命令 analyze_match_ai）。本目录剩下的提示词 / 清洗 / 归因代码只给复盘页、对局页 AI 分析
 * 与对拍生成器用（子项目 2 / 3c 删除；ai-eval 已于 3b-2 迁 Rust）。
 */
export type { AttributionResult, MatchAIState } from './types'
export { renderFallbackCritique } from './critiqueTemplate'

/** 低于该时长(秒)视为重开局,不做 AI 复盘（与 Rust ai_review::REMAKE_MAX_SECONDS 同步） */
export const REMAKE_MAX_SECONDS = 300
