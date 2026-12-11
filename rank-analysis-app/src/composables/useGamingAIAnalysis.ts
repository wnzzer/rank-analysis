/**
 * 对局页 AI 分析的状态与生命周期
 *
 * 面板显隐与请求生命周期是两件事：按钮的语义是「打开面板」，分析只在面板里没东西可看
 * （既不在跑、也没有结果）时才顺带发起；关掉面板不取消，随时能回来看进度或结果。
 *
 * 提示词、模型调用与清洗都在 Rust（命令 `analyze_game_ai`，会话由 Rust 自取）：这里只订阅
 * Channel 事件、管理运行代次，并在「重新分析」与卸载时取消在飞请求。
 *
 * @module composables/useGamingAIAnalysis
 */
import { computed, onScopeDispose, ref, type ComputedRef, type Ref } from 'vue'
import { invoke, Channel } from '@tauri-apps/api/core'
import { useMessage } from 'naive-ui'
import { prewarmAi } from '@renderer/services/ai/modelConfig'
import { renderAnalysisReport } from '@renderer/services/ai/matchDetail/renderReport'
import type { SessionData } from '@renderer/types/domain/gaming'

/** Rust `ai_game::GameAiEvent`（每请求恰好一个终止事件 `done` / `error`，取消时没有） */
export type GameAiEvent =
  { kind: 'content'; markdown: string } | { kind: 'done' } | { kind: 'error'; message: string }

/** 取消补发间隔：覆盖「取消先于 Rust 登记」的 IPC 乱序窗口 */
const CANCEL_RETRY_MS = 500

/** invoke 返回后等终止事件的宽限（Channel 投递与 invoke 响应不保证有序） */
const ORPHAN_GRACE_MS = 1500

let requestSeq = 0

/**
 * 对局页 AI 分析
 * @param sessionData - 对局会话（只读 phase 决定面板标题；分析用的会话由 Rust 自取）
 * @returns 面板与请求状态、打开面板与重新分析
 */
export function useGamingAIAnalysis(sessionData: Pick<SessionData, 'phase'>): {
  /** 是否有分析正在进行 */
  loading: Ref<boolean>
  /** Rust 清洗后的完整 markdown（每块整段替换） */
  result: Ref<string>
  /** 结果面板是否展示（可双向写，供 n-modal v-model） */
  showPanel: Ref<boolean>
  renderedResult: ComputedRef<string>
  panelTitle: ComputedRef<string>
  /** 按钮入口：总是打开面板；面板里没东西可看时才顺带发起分析 */
  openPanel: () => void
  /** 面板内「重新分析」：取消在飞请求，丢弃旧结果重跑 */
  rerun: () => Promise<void>
} {
  const message = useMessage()

  // 打开含 AI 入口的页面即预热 Claude 中转连接（没选 Claude 时不做事）
  prewarmAi()

  const loading = ref(false)
  const result = ref('')
  const showPanel = ref(false)

  /** Rust 已清洗，前端只渲染 */
  const renderedResult = computed(() => renderAnalysisReport(result.value))
  /** 面板标题：选人期是「阵容分析」，对局中/赛后沿用「AI 分析」 */
  const panelTitle = computed(() =>
    sessionData.phase === 'ChampSelect' ? '选人期阵容分析' : 'AI 分析'
  )

  /** 运行代次：发起新分析 / 卸载时自增，旧请求的事件靠它自我作废 */
  let runToken = 0
  /** 在飞请求的 requestId（收到终止事件后清空） */
  let inFlight: string | null = null
  /** 在飞请求的 Channel（取消时摘掉回调，迟到事件直接丢弃） */
  let inFlightChannel: Channel<GameAiEvent> | null = null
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
   * 取消在飞请求（同步发出、不等结果）。取消早于 Rust 登记会丢失，所以还没收到任何事件时
   * 补发一次延迟取消；正确性不依赖取消：旧 Channel 已摘回调、runToken 也已作废。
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

  onScopeDispose(() => {
    cancelInFlight()
    runToken++
  })

  function finish(): void {
    loading.value = false
    // 收尾后摘掉回调：兜底超时判失败之后若终止 / 内容事件迟到，不得二次提示或改写结果
    if (inFlightChannel) inFlightChannel.onmessage = () => {}
    inFlight = null
    inFlightChannel = null
    clearOrphanTimer()
  }

  function fail(reason: string): void {
    message.error('AI 分析出错: ' + (reason || 'AI 请求失败'))
    finish()
  }

  function handleEvent(evt: GameAiEvent): void {
    switch (evt.kind) {
      case 'content':
        result.value = evt.markdown
        break
      case 'done':
        finish()
        break
      case 'error':
        fail(evt.message)
        break
    }
  }

  async function run(): Promise<void> {
    cancelInFlight()
    const token = ++runToken
    const requestId = `game-ai-${Date.now()}-${++requestSeq}`
    inFlight = requestId
    inFlightSeen = false
    loading.value = true
    result.value = ''

    const channel = new Channel<GameAiEvent>()
    inFlightChannel = channel
    channel.onmessage = evt => {
      if (token !== runToken) return
      inFlightSeen = true
      handleEvent(evt)
    }
    try {
      await invoke('analyze_game_ai', { request: { requestId }, onEvent: channel })
      // 命令返回却没有终止事件（如 Rust 侧 Channel 发送失败按取消处理）：宽限后仍未收尾则报错
      if (token === runToken && inFlight === requestId) {
        clearOrphanTimer()
        orphanTimer = setTimeout(() => {
          if (token === runToken && inFlight === requestId) fail('AI 分析意外中断，请重试')
        }, ORPHAN_GRACE_MS)
      }
    } catch (error: unknown) {
      if (token !== runToken) return
      fail((error as Error)?.message || String(error) || '未知错误')
    }
  }

  function openPanel(): void {
    showPanel.value = true
    // 正在跑 → 回去看进度；已有结果 → 回去看结果。两者都不该再烧一次调用。
    if (loading.value || result.value) return
    void run()
  }

  async function rerun(): Promise<void> {
    showPanel.value = true
    await run()
  }

  return { loading, result, showPanel, renderedResult, panelTitle, openPanel, rerun }
}
