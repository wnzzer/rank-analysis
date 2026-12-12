/**
 * useGamingAIAnalysis 单元测试
 *
 * 回归重点：
 * 1. 面板显隐与请求生命周期解耦：关面板不取消、不重跑（旧实现曾把用户锁在面板外）
 * 2. Rust 事件协议：content 整段替换；done / error 收尾；过期请求的事件丢弃
 * 3. 取消：重新分析与卸载时取消在飞请求，未收到任何事件时 500ms 后补发；
 *    invoke 返回却没有终止事件时 1.5s 后报错
 *
 * @module composables/useGamingAIAnalysis
 */
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { defineComponent, reactive, nextTick } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'

const messageStub = { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }
vi.mock('naive-ui', () => ({ useMessage: () => messageStub }))
vi.mock('@renderer/services/ai/modelConfig', () => ({ prewarmAi: vi.fn() }))

const tauri = vi.hoisted(() => ({
  analyzeCalls: [] as Array<{
    requestId: string
    channel: { onmessage: (evt: unknown) => void }
  }>,
  cancelCalls: [] as string[],
  analyzeMode: 'pending' as 'pending' | 'resolve' | 'reject'
}))

vi.mock('@tauri-apps/api/core', () => ({
  Channel: class {
    onmessage: (evt: unknown) => void = () => {}
  },
  invoke: vi.fn((cmd: string, args: any) => {
    if (cmd === 'cancel_ai_stream') {
      tauri.cancelCalls.push(args.requestId)
      return Promise.resolve(true)
    }
    if (cmd === 'analyze_game_ai') {
      tauri.analyzeCalls.push({ requestId: args.request.requestId, channel: args.onEvent })
      if (tauri.analyzeMode === 'resolve') return Promise.resolve()
      if (tauri.analyzeMode === 'reject') return Promise.reject(new Error('boom-invoke'))
      return new Promise<void>(() => {})
    }
    return Promise.resolve(null)
  })
}))

import { useGamingAIAnalysis, type GameAiEvent } from './useGamingAIAnalysis'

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

function setup(phase = 'InProgress') {
  const sessionData = reactive({ phase })
  return withSetup(() => useGamingAIAnalysis(sessionData))
}

function send(i: number, evt: GameAiEvent): void {
  tauri.analyzeCalls[i].channel.onmessage(evt)
}

describe('useGamingAIAnalysis', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    tauri.analyzeCalls = []
    tauri.cancelCalls = []
    tauri.analyzeMode = 'pending'
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('首次打开：开面板并发起一次分析（只带 requestId）', async () => {
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    expect(result.showPanel.value).toBe(true)
    expect(result.loading.value).toBe(true)
    expect(tauri.analyzeCalls).toHaveLength(1)
    expect(tauri.analyzeCalls[0].requestId).toMatch(/^game-ai-/)
    unmount()
  })

  it('分析中关掉面板后再点按钮：面板重开，不发起第二次请求、不取消', async () => {
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    result.showPanel.value = false
    await nextTick()
    result.openPanel()
    await nextTick()
    expect(result.showPanel.value).toBe(true)
    expect(result.loading.value).toBe(true)
    expect(tauri.analyzeCalls).toHaveLength(1)
    expect(tauri.cancelCalls).toEqual([])
    unmount()
  })

  it('content 整段替换；done 后关面板再开：结果还在，不重跑', async () => {
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    send(0, { kind: 'content', markdown: '## 结论\n打野' })
    send(0, { kind: 'content', markdown: '## 结论\n打野节奏偏慢' })
    send(0, { kind: 'done' })
    await nextTick()
    expect(result.result.value).toBe('## 结论\n打野节奏偏慢')
    expect(result.loading.value).toBe(false)
    expect(result.renderedResult.value).toContain('打野节奏偏慢')
    expect(result.renderedResult.value).toContain('<h2')

    result.showPanel.value = false
    await nextTick()
    result.openPanel()
    await nextTick()
    expect(tauri.analyzeCalls).toHaveLength(1)
    unmount()
  })

  it('「重新分析」在飞时取消旧请求并重跑；旧通道的迟到事件被丢弃', async () => {
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    send(0, { kind: 'content', markdown: '旧结果' })
    const oldId = tauri.analyzeCalls[0].requestId

    void result.rerun()
    await nextTick()
    expect(tauri.cancelCalls).toEqual([oldId])
    expect(tauri.analyzeCalls).toHaveLength(2)
    expect(result.result.value).toBe('')
    expect(result.loading.value).toBe(true)

    send(0, { kind: 'content', markdown: '迟到的旧文本' })
    send(0, { kind: 'done' })
    await nextTick()
    expect(result.result.value).toBe('')
    expect(result.loading.value).toBe(true)

    send(1, { kind: 'content', markdown: '新结果' })
    send(1, { kind: 'done' })
    await nextTick()
    expect(result.result.value).toBe('新结果')
    expect(result.loading.value).toBe(false)
    unmount()
  })

  it('重新分析时旧请求还没收到事件：500ms 后补发取消，新请求不受影响', async () => {
    vi.useFakeTimers()
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    const oldId = tauri.analyzeCalls[0].requestId
    void result.rerun()
    await nextTick()
    expect(tauri.cancelCalls).toEqual([oldId])
    vi.advanceTimersByTime(500)
    expect(tauri.cancelCalls).toEqual([oldId, oldId])
    unmount()
  })

  it('出错：loading 复位、提示带前缀、保留已流入内容；无结果时再点可重新发起', async () => {
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    send(0, { kind: 'error', message: 'boom' })
    await nextTick()
    expect(result.loading.value).toBe(false)
    expect(messageStub.error).toHaveBeenCalledWith('AI 分析出错: boom')

    result.openPanel()
    await nextTick()
    expect(tauri.analyzeCalls).toHaveLength(2)

    send(1, { kind: 'content', markdown: '半截' })
    send(1, { kind: 'error', message: '首响应超时' })
    await nextTick()
    expect(result.result.value).toBe('半截')
    unmount()
  })

  it('错误原因为空：提示「AI 请求失败」', async () => {
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    send(0, { kind: 'error', message: '' })
    expect(messageStub.error).toHaveBeenCalledWith('AI 分析出错: AI 请求失败')
    unmount()
  })

  it('卸载时取消在飞请求；还没收到事件则 500ms 后补发一次', async () => {
    vi.useFakeTimers()
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    const id = tauri.analyzeCalls[0].requestId
    unmount()
    expect(tauri.cancelCalls).toEqual([id])
    vi.advanceTimersByTime(500)
    expect(tauri.cancelCalls).toEqual([id, id])
  })

  it('已收到事件后卸载：只取消一次', async () => {
    vi.useFakeTimers()
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    send(0, { kind: 'content', markdown: 'x' })
    unmount()
    vi.advanceTimersByTime(500)
    expect(tauri.cancelCalls).toHaveLength(1)
  })

  it('已结束的请求卸载时不再取消', async () => {
    const { result, unmount } = setup()
    result.openPanel()
    await nextTick()
    send(0, { kind: 'done' })
    unmount()
    expect(tauri.cancelCalls).toEqual([])
  })

  it('invoke 返回却没有终止事件：1.5 秒后报错并结束加载', async () => {
    vi.useFakeTimers()
    tauri.analyzeMode = 'resolve'
    const { result, unmount } = setup()
    result.openPanel()
    await flushPromises()
    expect(result.loading.value).toBe(true)
    vi.advanceTimersByTime(1500)
    expect(result.loading.value).toBe(false)
    expect(messageStub.error).toHaveBeenCalledWith('AI 分析出错: AI 分析意外中断，请重试')
    unmount()
  })

  it('兜底超时判失败后迟到的事件被丢弃：不二次提示、不改写结果', async () => {
    vi.useFakeTimers()
    tauri.analyzeMode = 'resolve'
    const { result, unmount } = setup()
    result.openPanel()
    await flushPromises()
    vi.advanceTimersByTime(1500)
    expect(messageStub.error).toHaveBeenCalledTimes(1)
    send(0, { kind: 'content', markdown: '迟到内容' })
    send(0, { kind: 'error', message: '迟到错误' })
    expect(messageStub.error).toHaveBeenCalledTimes(1)
    expect(result.result.value).toBe('')
    unmount()
  })

  it('invoke 返回后终止事件在宽限内到达：不误报', async () => {
    vi.useFakeTimers()
    tauri.analyzeMode = 'resolve'
    const { result, unmount } = setup()
    result.openPanel()
    await flushPromises()
    send(0, { kind: 'done' })
    vi.advanceTimersByTime(3000)
    expect(messageStub.error).not.toHaveBeenCalled()
    unmount()
  })

  it('invoke 返回后重新分析：旧宽限定时器作废，不误伤新请求', async () => {
    vi.useFakeTimers()
    tauri.analyzeMode = 'resolve'
    const { result, unmount } = setup()
    result.openPanel()
    await flushPromises()
    tauri.analyzeMode = 'pending'
    void result.rerun()
    await flushPromises()
    vi.advanceTimersByTime(3000)
    expect(messageStub.error).not.toHaveBeenCalled()
    expect(result.loading.value).toBe(true)
    unmount()
  })

  it('invoke 被拒：报错并复位', async () => {
    tauri.analyzeMode = 'reject'
    const { result, unmount } = setup()
    result.openPanel()
    await flushPromises()
    expect(result.loading.value).toBe(false)
    expect(messageStub.error).toHaveBeenCalledWith('AI 分析出错: boom-invoke')
    unmount()
  })

  it('面板标题随阶段切换', () => {
    const inGame = setup('InProgress')
    expect(inGame.result.panelTitle.value).toBe('AI 分析')
    inGame.unmount()
    const champSelect = setup('ChampSelect')
    expect(champSelect.result.panelTitle.value).toBe('选人期阵容分析')
    champSelect.unmount()
  })
})
