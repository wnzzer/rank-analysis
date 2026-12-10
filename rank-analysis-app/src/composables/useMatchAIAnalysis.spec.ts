/**
 * useMatchAIAnalysis 单元测试（Rust 编排版：invoke('analyze_match_ai') + Channel 事件）
 *
 * 回归重点：
 * - 整局点评自动生成但不重复烧 API；单人点评换目标即重新分析，旧请求被取消、迟到事件被代次作废；
 * - 显式重跑清空旧结果；换对局 / 卸载时取消在飞请求；
 * - 事件：content 整段替换、done / fallback / error 收尾；时间线不可用时顶部有降级提示。
 *
 * @module composables/useMatchAIAnalysis
 */
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { defineComponent, ref, nextTick } from 'vue'
import { mount } from '@vue/test-utils'
import type { Game } from '@renderer/types/domain/match'

const h = vi.hoisted(() => ({
  channels: [] as Array<{ onmessage?: (e: unknown) => void }>,
  invoke: vi.fn()
}))
const messageStub = { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }
vi.mock('naive-ui', () => ({ useMessage: () => messageStub }))
vi.mock('@renderer/services/ai/modelConfig', () => ({ prewarmAi: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({
  invoke: h.invoke,
  Channel: class {
    onmessage?: (e: unknown) => void
    constructor() {
      h.channels.push(this)
    }
  }
}))

import { useMatchAIAnalysis, type ReviewEvent } from './useMatchAIAnalysis'

const GAME = {
  gameId: 1,
  gameDuration: 1800,
  participants: [],
  participantIdentities: []
} as unknown as Game

/** analyze_match_ai 永不自己 resolve（与真实一致：命令在终止事件之后才返回，测试只看事件） */
function arm(): void {
  h.invoke.mockImplementation((cmd: string) =>
    cmd === 'analyze_match_ai' ? new Promise(() => {}) : Promise.resolve(true)
  )
}

const analyzeCalls = () => h.invoke.mock.calls.filter(c => c[0] === 'analyze_match_ai')
const cancelCalls = () => h.invoke.mock.calls.filter(c => c[0] === 'cancel_ai_stream')
const send = (i: number, e: ReviewEvent) => h.channels[i].onmessage?.(e)

function withSetup<T>(composable: () => T): { result: T; unmount: () => void } {
  let result!: T
  const Wrapper = defineComponent({
    setup() {
      result = composable()
      return () => null
    }
  })
  const wrapper = mount(Wrapper)
  return { result, unmount: () => wrapper.unmount() }
}

const setup = () => withSetup(() => useMatchAIAnalysis(ref(GAME)))

async function flush(): Promise<void> {
  for (let i = 0; i < 10; i++) await Promise.resolve()
}

describe('useMatchAIAnalysis', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    h.channels.length = 0
    arm()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('ensureOverview 首次调用：发起一次整局分析', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    expect(result.aiMode.value).toBe('overview')
    expect(result.aiLoading.value).toBe(true)
    expect(analyzeCalls()).toHaveLength(1)
    const arg = analyzeCalls()[0][1] as { request: Record<string, unknown> }
    expect(arg.request.mode).toBe('overview')
    expect(arg.request.participantId).toBeUndefined()
    expect(typeof arg.request.requestId).toBe('string')
    expect(arg.request.game).toEqual(GAME)
    unmount()
  })

  it('整局在飞时再次 ensureOverview：不发第二次', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    void result.ensureOverview()
    await flush()
    expect(analyzeCalls()).toHaveLength(1)
    unmount()
  })

  it('整局完成后再 ensureOverview：结果还在，不重跑', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    send(0, { kind: 'content', markdown: '## 结论\n下路对线崩了' })
    send(0, { kind: 'done', cached: false })
    await nextTick()
    void result.ensureOverview()
    await flush()
    expect(result.aiResult.value).toContain('下路对线崩了')
    expect(result.aiState.value).toBe('done')
    expect(analyzeCalls()).toHaveLength(1)
    unmount()
  })

  it('content 是整段替换（Rust 每块推清洗后的全文）', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    send(0, { kind: 'content', markdown: '第一版' })
    expect(result.aiState.value).toBe('critique')
    send(0, { kind: 'content', markdown: '第一版。第二句' })
    expect(result.aiResult.value).toBe('第一版。第二句')
    unmount()
  })

  it('requestPlayer：换目标即重新分析，并取消在飞的整局请求', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    const firstId = (analyzeCalls()[0][1] as { request: { requestId: string } }).request.requestId
    void result.requestPlayer(3)
    await flush()
    expect(result.aiMode.value).toBe('player')
    expect(result.aiTargetParticipantId.value).toBe(3)
    expect(analyzeCalls()).toHaveLength(2)
    expect((analyzeCalls()[1][1] as { request: Record<string, unknown> }).request).toMatchObject({
      mode: 'player',
      participantId: 3
    })
    expect(cancelCalls()).toEqual([['cancel_ai_stream', { requestId: firstId }]])
    send(0, { kind: 'content', markdown: '整局迟到的内容' })
    send(1, { kind: 'content', markdown: '单人内容' })
    await nextTick()
    expect(result.aiResult.value).toBe('单人内容')
    unmount()
  })

  it('已完成的请求不再取消；同一玩家重复 requestPlayer 不重跑', async () => {
    const { result, unmount } = setup()
    void result.requestPlayer(3)
    await flush()
    send(0, { kind: 'content', markdown: '单人缓存内容' })
    send(0, { kind: 'done', cached: true })
    void result.requestPlayer(3)
    await flush()
    expect(analyzeCalls()).toHaveLength(1)
    void result.runCurrentAiAnalysis()
    await flush()
    expect(cancelCalls()).toHaveLength(0)
    expect(analyzeCalls()).toHaveLength(2)
    expect(result.aiResult.value).toBe('')
    unmount()
  })

  it('时间线不可用：渲染结果顶部带降级提示；卡片用于引用角标', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    send(0, {
      kind: 'cards',
      cards: [
        {
          id: 'D1',
          kind: 'death',
          subjects: [],
          minute: 1,
          text: '1:00 卡片原文',
          numbers: [],
          weight: 0
        }
      ],
      status: 'unavailable'
    })
    send(0, { kind: 'content', markdown: '点评正文 [D1]' })
    await nextTick()
    expect(result.aiTimelineStatus.value).toBe('unavailable')
    expect(result.renderedAiResult.value).toContain('本局时间线不可用')
    expect(result.renderedAiResult.value).toContain(
      '<sup class="ai-cite" title="1:00 卡片原文">D1</sup>'
    )
    unmount()
  })

  it('resetOnGameChange 复位状态并取消在飞请求', async () => {
    const { result, unmount } = setup()
    void result.requestPlayer(3)
    await flush()
    send(0, { kind: 'cards', cards: null, status: 'unavailable' })
    send(0, { kind: 'attribution', attribution: { winReason: 'x', verdicts: [] } })
    send(0, { kind: 'entities', material: { players: [] } })
    result.resetOnGameChange()
    expect(cancelCalls()).toHaveLength(1)
    expect(result.aiLoading.value).toBe(false)
    expect(result.aiResult.value).toBe('')
    expect(result.aiMode.value).toBe('overview')
    expect(result.aiTargetParticipantId.value).toBeNull()
    expect(result.aiTimelineStatus.value).toBeNull()
    expect(result.aiTimelineCards.value).toBeNull()
    expect(result.aiAttribution.value).toBeNull()
    expect(result.aiEntityFacts.value).toBeNull()
    unmount()
  })

  it('error 事件：aiError 记录原因并体现在 aiStateLabel；重跑时清空', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    send(0, { kind: 'error', message: 'no players in snapshot' })
    await nextTick()
    expect(result.aiState.value).toBe('error')
    expect(result.aiError.value).toBe('no players in snapshot')
    expect(result.aiStateLabel.value).toContain('no players in snapshot')
    expect(messageStub.error).toHaveBeenCalled()
    void result.runCurrentAiAnalysis()
    await flush()
    expect(result.aiError.value).toBeNull()
    unmount()
  })

  it('fallback 事件：展示兜底全文、记录原因、以 done 收尾，且不自动重试', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    send(0, {
      kind: 'fallback',
      markdown: '> Stage 2 AI 不可用，已切换简版报告。',
      reason: '额度不足'
    })
    await nextTick()
    expect(result.aiResult.value).toContain('Stage 2 AI 不可用')
    expect(result.aiError.value).toBe('额度不足')
    expect(result.aiState.value).toBe('done')
    expect(result.aiLoading.value).toBe(false)
    expect(messageStub.error).toHaveBeenCalledWith('AI 分析出错: 额度不足')
    void result.ensureOverview()
    await flush()
    expect(analyzeCalls()).toHaveLength(1)
    unmount()
  })

  it('invoke 本身失败：进入 error 态', async () => {
    h.invoke.mockImplementation((cmd: string) =>
      cmd === 'analyze_match_ai'
        ? Promise.reject(new Error('command not found'))
        : Promise.resolve(true)
    )
    const { result, unmount } = setup()
    await result.ensureOverview()
    await flush()
    expect(result.aiState.value).toBe('error')
    expect(result.aiError.value).toBe('command not found')
    unmount()
  })

  it('组件卸载时取消在飞请求', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    unmount()
    expect(cancelCalls()).toHaveLength(1)
  })

  it('尚未收到事件就被取消：补发一次延迟取消；已收到事件的不补发', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    void result.requestPlayer(3)
    await flush()
    expect(cancelCalls()).toHaveLength(1)
    vi.advanceTimersByTime(600)
    expect(cancelCalls()).toHaveLength(2)
    send(1, { kind: 'content', markdown: 'x' })
    result.resetOnGameChange()
    vi.advanceTimersByTime(600)
    expect(cancelCalls()).toHaveLength(3)
    unmount()
  })

  it('旧请求的终止事件不会收尾新请求', async () => {
    const { result, unmount } = setup()
    void result.ensureOverview()
    await flush()
    void result.requestPlayer(3)
    await flush()
    send(0, { kind: 'done', cached: false })
    send(0, { kind: 'error', message: '旧请求' })
    expect(result.aiLoading.value).toBe(true)
    expect(result.aiError.value).toBeNull()
    unmount()
  })

  /** 让 analyze_match_ai 立即 resolve（命令返回，但不一定有终止事件） */
  function armResolving(): void {
    h.invoke.mockImplementation(() => Promise.resolve(true))
  }

  it('invoke 返回却无终止事件：宽限后进入 error 态', async () => {
    armResolving()
    const { result, unmount } = setup()
    await result.ensureOverview()
    await flush()
    expect(result.aiLoading.value).toBe(true)
    vi.advanceTimersByTime(1600)
    expect(result.aiState.value).toBe('error')
    expect(result.aiLoading.value).toBe(false)
    expect(result.aiError.value).toBe('AI 复盘意外中断，请重试')
    unmount()
  })

  it('invoke 返回后宽限内终止事件到达：不报错', async () => {
    armResolving()
    const { result, unmount } = setup()
    await result.ensureOverview()
    await flush()
    send(0, { kind: 'content', markdown: '正文' })
    send(0, { kind: 'done', cached: false })
    vi.advanceTimersByTime(3000)
    expect(result.aiState.value).toBe('done')
    expect(result.aiError.value).toBeNull()
    unmount()
  })

  it('宽限内切换目标：新请求不受旧定时器影响', async () => {
    armResolving()
    const { result, unmount } = setup()
    await result.ensureOverview()
    await flush()
    h.invoke.mockImplementation((cmd: string) =>
      cmd === 'analyze_match_ai' ? new Promise(() => {}) : Promise.resolve(true)
    )
    void result.requestPlayer(3)
    await flush()
    vi.advanceTimersByTime(3000)
    expect(result.aiState.value).toBe('attribution')
    expect(result.aiLoading.value).toBe(true)
    expect(result.aiError.value).toBeNull()
    unmount()
  })
})
