/**
 * AI 标签建议相关的 TypeScript 类型，与 Rust schema
 * (src-tauri/src/command/user_tag_config.rs) 严格同构。
 *
 * Operator 序列化为字符串符号（"<", ">=" 等），不是枚举名。
 * TagEvent / TagSuggestOutcome 对应 Rust src-tauri/src/ai_tags/mod.rs 的事件。
 */

export type Operator = '>' | '>=' | '<' | '<=' | '==' | '!='
export type StreakType = 'win' | 'loss'

export type MatchFilter =
  | { type: 'queue'; ids: number[] }
  | { type: 'champion'; ids: number[] }
  | { type: 'stat'; metric: string; op: Operator; value: number }
  // 只取最近 N 场（按时间倒序截断）
  | { type: 'recent'; count: number }

export type MatchRefresh =
  | { type: 'count'; op: Operator; value: number }
  | { type: 'average'; metric: string; op: Operator; value: number }
  | { type: 'sum'; metric: string; op: Operator; value: number }
  | { type: 'max'; metric: string; op: Operator; value: number }
  | { type: 'min'; metric: string; op: Operator; value: number }
  | { type: 'streak'; min: number; kind: StreakType }
  // 去重英雄数量与阈值比较
  | { type: 'distinctChampions'; op: Operator; value: number }
  // 单场指标满足 (gameOp, gameValue) 的场次占比与 (op, value) 比较；
  // gameOp/gameValue 对应 Rust 侧 serde rename 后的字段名
  | {
      type: 'ratio'
      metric: string
      gameOp: Operator
      gameValue: number
      op: Operator
      value: number
    }

export type TagCondition =
  | { type: 'and'; conditions: TagCondition[] }
  | { type: 'or'; conditions: TagCondition[] }
  | { type: 'not'; condition: TagCondition }
  | { type: 'history'; filters: MatchFilter[]; refresh: MatchRefresh }
  | { type: 'currentQueue'; ids: number[] }
  | { type: 'currentChampion'; ids: number[] }

export interface TagConfig {
  id: string
  name: string
  desc: string
  good: boolean
  enabled: boolean
  condition: TagCondition
  isDefault: boolean
}

/** AI 输出的单条候选（采用前/后），叠加 adopted 状态用于 UI 灰态。 */
export type TagSuggestion = TagConfig & { adopted?: boolean }

export interface TagSuggestResult {
  good: TagSuggestion[]
  bad: TagSuggestion[]
  droppedCount: number
  generatedAt: string // ISO timestamp
}

/**
 * Rust `ai_tags::TagEvent`（`suggest_tags` 经 Channel 推送）：
 * 每请求恰好一个终止事件 done / insufficient / error，被取消时没有
 */
export type TagEvent =
  | { kind: 'stage1Done' }
  | { kind: 'stage2'; text: string }
  | { kind: 'done'; suggestions: TagSuggestResult; cached: boolean }
  | { kind: 'insufficient'; gameCount: number }
  | { kind: 'error'; message: string; parseError: boolean }

/** 弹窗展示的终态 */
export type TagSuggestOutcome =
  | { kind: 'ok'; result: TagSuggestResult }
  | { kind: 'insufficient'; gameCount: number }
  | { kind: 'aiError'; error: string }
  | { kind: 'parseError'; error: string }
