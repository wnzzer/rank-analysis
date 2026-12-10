/**
 * 战绩详情「复盘」标签页的 AI 点评流控制。
 * 整局点评在标签打开时自动生成（ensureOverview），单人点评按需生成（requestPlayer）。
 * 编排（时间线、画像、提示词、缓存、流式、逐块清洗）全部在 Rust `analyze_match_ai`，
 * 这里只订阅 Channel 事件、管理状态机与运行代次，并在换目标 / 换对局 / 卸载时取消在飞请求。
 */

import { computed, onScopeDispose, ref, toValue, type MaybeRefOrGetter } from 'vue'
import { invoke, Channel } from '@tauri-apps/api/core'
import { useMessage } from 'naive-ui'
import { prewarmAi } from '@renderer/services/ai/modelConfig'
import type { Game } from '@renderer/types/domain/match'
import type {
  AttributionResult,
  MatchAIState,
  MatchDetailAnalysisMode
} from '@renderer/services/ai'
import { renderAnalysisReport } from '@renderer/services/ai/matchDetail/renderReport'
import type { MisattributionMaterial } from '@renderer/services/ai/matchDetail/misattribution'
import type { TimelineCard, TimelineStatus } from '@renderer/services/ai/shared/timeline'

/** Rust `ai_review::ReviewEvent`（`analyze_match_ai` 经 Channel 推送；每请求恰好一个终止事件，取消时没有） */
export type ReviewEvent =
  | { kind: 'cards'; cards: TimelineCard[] | null; status: TimelineStatus }
  | { kind: 'attribution'; attribution: AttributionResult }
  | { kind: 'entities'; material: MisattributionMaterial }
  | { kind: 'content'; markdown: string }
  | { kind: 'done'; cached: boolean }
  | { kind: 'fallback'; markdown: string; reason: string }
  | { kind: 'error'; message: string }

/** 时间线拉取失败时拼在点评顶部的降级提示（清洗对它恒等，见对拍生成器断言） */
const TIMELINE_NOTICE = '> 本局时间线不可用，已按终局数据复盘\n\n'

/** 取消补发间隔：覆盖「取消先于 Rust 登记」的 IPC 乱序窗口 */
const CANCEL_RETRY_MS = 500

/** invoke 返回后等终止事件的宽限（Channel 投递与 invoke 响应不保证有序） */
const ORPHAN_GRACE_MS = 1500

let requestSeq = 0

export function useMatchAIAnalysis(game: MaybeRefOrGetter<Game | null>) {
  const message = useMessage()

  // 打开含 AI 入口的页面即预热 Claude 中转连接（没选 Claude 时不做事）
  prewarmAi()

  const aiLoading = ref(false)
  /** Rust 清洗后的完整 markdown（每块整段替换） */
  const aiResult = ref('')
  const aiState = ref<MatchAIState>('idle')
  const aiAttribution = ref<AttributionResult | null>(null)
  const aiTimelineCards = ref<TimelineCard[] | null>(null)
  const aiTimelineStatus = ref<TimelineStatus | null>(null)
  const aiEntityFacts = ref<MisattributionMaterial | null>(null)
  const aiMode = ref<MatchDetailAnalysisMode>('overview')
  const aiTargetParticipantId = ref<number | null>(null)
  /** 最近一次生成失败的原因；新一轮分析开始时清空 */
  const aiError = ref<string | null>(null)

  /** 当前结果 / 在飞请求对应的「模式 + 目标」 */
  const resultKey = ref<string | null>(null)
  const currentKey = (): string =>
    `${aiMode.value}:${aiMode.value === 'player' ? aiTargetParticipantId.value : ''}`

  /** 运行代次：换对局 / 发起新分析时自增，旧请求的事件靠它自我作废 */
  let runToken = 0
  /** 在飞请求的 requestId（收到终止事件后清空） */
  let inFlight: string | null = null

  /** 在飞请求的 Channel（取消时摘掉回调，迟到事件直接丢弃） */
  let inFlightChannel: Channel<ReviewEvent> | null = null
  /** 在飞请求是否已收到过事件（收到过说明 Rust 侧已登记，取消不会丢） */
  let inFlightSeen = false
  /** invoke 已返回但终止事件未到时的兜底定时器 */
  let orphanTimer: ReturnType<typeof setTimeout> | null = null

  function clearOrphanTimer(): void {
    if (orphanTimer) clearTimeout(orphanTimer)
    orphanTimer = null
  }

  function sendCancel(requestId: string): void {
    try {
      void invoke('cancel_ai_stream', { requestId }).catch(() => {})
    } catch {
      // 非 Tauri 环境 invoke 会同步抛错：取消只是优化，忽略
    }
  }

  /**
   * 取消在飞请求（同步发出、不等结果：失败说明它已经结束）。
   * 取消早于 Rust 侧登记 requestId 会丢失，所以还没收到任何事件时补发一次延迟取消；
   * 正确性不依赖取消：旧 Channel 已摘回调、runToken 也已作废，迟到事件不会进状态。
   */
  function cancelInFlight(): void {
    clearOrphanTimer()
    if (!inFlight) return
    const requestId = inFlight
    const seen = inFlightSeen
    if (inFlightChannel) inFlightChannel.onmessage = () => {}
    inFlight = null
    inFlightChannel = null
    sendCancel(requestId)
    if (!seen) setTimeout(() => sendCancel(requestId), CANCEL_RETRY_MS)
  }

  onScopeDispose(cancelInFlight)

  const renderedAiResult = computed(() => {
    const raw = aiResult.value
    const markdown =
      raw && aiTimelineStatus.value === 'unavailable' ? `${TIMELINE_NOTICE}${raw}` : raw
    return renderAnalysisReport(markdown, aiTimelineCards.value ?? undefined)
  })
  const aiStateLabel = computed(() => {
    switch (aiState.value) {
      case 'attribution':
        return 'AI 正在归因...'
      case 'critique':
        return '正在生成锐评...'
      case 'error':
        return aiError.value ? `AI 分析失败：${aiError.value}` : 'AI 分析失败'
      default:
        return ''
    }
  })

  function finish(): void {
    aiState.value = 'done'
    aiLoading.value = false
    inFlight = null
    inFlightChannel = null
    clearOrphanTimer()
  }

  function fail(reason: string): void {
    aiState.value = 'error'
    aiError.value = reason
    message.error('AI 分析出错: ' + reason)
    aiLoading.value = false
    inFlight = null
    inFlightChannel = null
    clearOrphanTimer()
  }

  function handleEvent(evt: ReviewEvent): void {
    switch (evt.kind) {
      case 'cards':
        aiTimelineCards.value = evt.cards
        aiTimelineStatus.value = evt.status
        break
      case 'attribution':
        aiAttribution.value = evt.attribution
        break
      case 'entities':
        aiEntityFacts.value = evt.material
        break
      case 'content':
        if (aiState.value === 'attribution') aiState.value = 'critique'
        aiResult.value = evt.markdown
        break
      case 'done':
        finish()
        break
      case 'fallback':
        // 与原 TS 一致：流式失败先报错，再展示兜底全文并以 done 收尾
        aiResult.value = evt.markdown
        aiError.value = evt.reason
        message.error('AI 分析出错: ' + evt.reason)
        finish()
        break
      case 'error':
        fail(evt.message)
        break
    }
  }

  function resetFields(): void {
    aiResult.value = ''
    aiAttribution.value = null
    aiTimelineCards.value = null
    aiTimelineStatus.value = null
    aiEntityFacts.value = null
    aiError.value = null
  }

  /** 按当前模式与目标发起一次分析（显式重跑也走这里）；同一目标在飞不重复，换目标取消旧请求 */
  async function runCurrentAiAnalysis() {
    const g = toValue(game)
    if (!g) return
    if (aiLoading.value && resultKey.value === currentKey()) return
    if (aiMode.value === 'player' && !aiTargetParticipantId.value) {
      message.warning('请选择要分析的玩家')
      return
    }

    cancelInFlight()
    const token = ++runToken
    const requestId = `match-ai-${g.gameId}-${Date.now()}-${++requestSeq}`
    inFlight = requestId
    inFlightSeen = false
    aiLoading.value = true
    resetFields()
    resultKey.value = currentKey()
    aiState.value = 'attribution'

    const channel = new Channel<ReviewEvent>()
    inFlightChannel = channel
    channel.onmessage = evt => {
      if (token !== runToken) return
      inFlightSeen = true
      handleEvent(evt)
    }
    try {
      await invoke('analyze_match_ai', {
        request: {
          game: g,
          mode: aiMode.value,
          participantId:
            aiMode.value === 'player' ? (aiTargetParticipantId.value ?? undefined) : undefined,
          requestId
        },
        onEvent: channel
      })
      // 命令返回却没有终止事件（如 Rust 侧 Channel 发送失败按取消处理）：宽限后仍未收尾则报错，避免加载态卡死
      if (token === runToken && inFlight === requestId) {
        clearOrphanTimer()
        orphanTimer = setTimeout(() => {
          if (token === runToken && inFlight === requestId) fail('AI 复盘意外中断，请重试')
        }, ORPHAN_GRACE_MS)
      }
    } catch (error: unknown) {
      if (token !== runToken) return
      fail((error as Error)?.message || String(error) || '未知错误')
    }
  }

  /** 已经有东西可看吗？同一目标在飞（等它）或已有结果（直接看）都不该再烧一次 API */
  function hasSomethingToShow(): boolean {
    return resultKey.value === currentKey() && (aiLoading.value || aiResult.value !== '')
  }

  /** 整局点评：标签页打开时调用；已有 / 在飞 / 刚失败过都不重跑（只有显式「重新生成」才重跑） */
  async function ensureOverview() {
    aiMode.value = 'overview'
    aiTargetParticipantId.value = null
    if (hasSomethingToShow()) return
    if (resultKey.value === currentKey() && (aiState.value === 'error' || aiError.value)) return
    await runCurrentAiAnalysis()
  }

  /** 单人点评：同一玩家已有 / 在飞则不重跑 */
  async function requestPlayer(participantId: number) {
    aiMode.value = 'player'
    aiTargetParticipantId.value = participantId
    if (hasSomethingToShow()) return
    await runCurrentAiAnalysis()
  }

  function resetOnGameChange() {
    // 取消在飞请求，并让它迟到的事件不会流进新对局的点评
    cancelInFlight()
    runToken++
    aiLoading.value = false
    resultKey.value = null
    aiState.value = 'idle'
    resetFields()
    aiMode.value = 'overview'
    aiTargetParticipantId.value = null
  }

  return {
    aiLoading,
    aiResult,
    aiState,
    aiStateLabel,
    aiMode,
    aiTargetParticipantId,
    aiError,
    aiTimelineStatus,
    aiTimelineCards,
    aiAttribution,
    aiEntityFacts,
    renderedAiResult,
    runCurrentAiAnalysis,
    ensureOverview,
    requestPlayer,
    resetOnGameChange
  }
}
