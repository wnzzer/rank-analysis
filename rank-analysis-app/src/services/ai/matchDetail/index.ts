export type { AttributionResult, MatchAIState } from './types'

/** 低于该时长(秒)视为重开局,不做 AI 复盘（与 Rust ai_review::REMAKE_MAX_SECONDS 同步） */
export const REMAKE_MAX_SECONDS = 300
