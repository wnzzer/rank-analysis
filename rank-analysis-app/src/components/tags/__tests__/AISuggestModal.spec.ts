/**
 * AISuggestModal 组件单元测试
 *
 * 回归重点：
 * 1. Rust 事件协议：stage1Done / stage2 推进加载文案；done / insufficient / error 三种终态
 * 2. 采用：save_tag_configs 合并已有标签，并通知 Rust 标记已采用
 * 3. 取消：关弹窗 / 卸载取消在飞请求（未收到事件时 500ms 补发），迟到事件丢弃，重开重新请求；
 *    invoke 返回却没有终止事件时 1.5s 后报错
 *
 * @module components/tags/__tests__/AISuggestModal
 */
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import type { TagEvent, TagSuggestResult } from '@renderer/types/tagSuggest'

const tauri = vi.hoisted(() => ({
  suggestCalls: [] as Array<{
    requestId: string
    force: boolean
    channel: { onmessage: (evt: unknown) => void }
  }>,
  cancelCalls: [] as string[],
  adoptedCalls: [] as string[],
  saved: [] as unknown[],
  suggestMode: 'pending' as 'pending' | 'resolve' | 'reject',
  saveFails: false
}))

/** 测试用到的各命令参数（invoke mock 按命令取字段） */
interface MockInvokeArgs {
  request: { requestId: string; force: boolean }
  onEvent: { onmessage: (evt: unknown) => void }
  requestId: string
  configs: unknown
  suggestionId: string
}

vi.mock('@tauri-apps/api/core', () => ({
  Channel: class {
    onmessage: (evt: unknown) => void = () => {}
  },
  invoke: vi.fn((cmd: string, rawArgs?: unknown) => {
    const args = (rawArgs ?? {}) as MockInvokeArgs
    switch (cmd) {
      case 'suggest_tags':
        tauri.suggestCalls.push({
          requestId: args.request.requestId,
          force: args.request.force,
          channel: args.onEvent
        })
        if (tauri.suggestMode === 'resolve') return Promise.resolve()
        if (tauri.suggestMode === 'reject') return Promise.reject(new Error('boom-invoke'))
        return new Promise<void>(() => {})
      case 'cancel_ai_stream':
        tauri.cancelCalls.push(args.requestId)
        return Promise.resolve(true)
      case 'get_all_tag_configs':
        return Promise.resolve([{ id: 'existing', name: 'X' }])
      case 'save_tag_configs':
        if (tauri.saveFails) return Promise.reject(new Error('save-failed'))
        tauri.saved.push(args.configs)
        return Promise.resolve()
      case 'mark_tag_suggestion_adopted':
        tauri.adoptedCalls.push(args.suggestionId)
        return Promise.resolve(true)
      default:
        return Promise.reject(new Error('unexpected: ' + cmd))
    }
  })
}))

import AISuggestModal from '../AISuggestModal.vue'

/**
 * Naive-UI 在 jsdom 中通过 teleport 渲染 NModal，按组件名注册 stub 让内容内联渲染。
 */
const stubs = {
  Modal: { template: '<div><slot /></div>' },
  Card: { template: '<div><slot /><slot name="header-extra" /></div>' },
  // 声明 emits：否则 onClick 还会作为原生监听透传到根 <button>，一次点击触发两次
  Button: {
    emits: ['click'],
    template: '<button :disabled="$attrs.disabled" @click="$emit(\'click\')"><slot /></button>'
  },
  Tag: { template: '<span><slot /></span>' },
  Space: { template: '<div><slot /></div>' },
  Spin: { template: '<div>spinning</div>' },
  Empty: { template: '<div>{{ $attrs.description }}<slot /><slot name="extra" /></div>' },
  Text: { template: '<span><slot /></span>' }
}

function send(i: number, evt: TagEvent): void {
  tauri.suggestCalls[i].channel.onmessage(evt)
}

function result(over: Partial<TagSuggestResult> = {}): TagSuggestResult {
  return {
    good: [
      {
        id: 'g1',
        name: '中路雕将',
        desc: 'ok',
        good: true,
        enabled: true,
        condition: { type: 'currentQueue', ids: [420] },
        isDefault: false
      }
    ],
    bad: [
      {
        id: 'b1',
        name: '兵线漂泊',
        desc: 'bad',
        good: false,
        enabled: true,
        condition: { type: 'currentQueue', ids: [420] },
        isDefault: false
      }
    ],
    droppedCount: 0,
    generatedAt: '2026-05-02T00:00:00.000Z',
    ...over
  }
}

async function open(): Promise<VueWrapper> {
  const w = mount(AISuggestModal, { props: { show: true }, global: { stubs } })
  await flushPromises()
  return w
}

beforeEach(() => {
  vi.clearAllMocks()
  tauri.suggestCalls = []
  tauri.cancelCalls = []
  tauri.adoptedCalls = []
  tauri.saved = []
  tauri.suggestMode = 'pending'
  tauri.saveFails = false
})

afterEach(() => {
  vi.useRealTimers()
})

describe('AISuggestModal', () => {
  it('打开即请求一次（不强制刷新），加载文案随阶段推进', async () => {
    const w = await open()
    expect(tauri.suggestCalls).toHaveLength(1)
    expect(tauri.suggestCalls[0].force).toBe(false)
    expect(tauri.suggestCalls[0].requestId).toMatch(/^tag-suggest-/)
    expect(w.text()).toContain('AI 分析中')
    send(0, { kind: 'stage1Done' })
    send(0, { kind: 'stage2', text: '{"good":' })
    await flushPromises()
    expect(w.text()).toContain('已收到 8 字')
    w.unmount()
  })

  it('insufficient：显示近期对局太少', async () => {
    const w = await open()
    send(0, { kind: 'insufficient', gameCount: 3 })
    await flushPromises()
    expect(w.text()).toContain('近期对局太少（3 局）')
    w.unmount()
  })

  it('done：渲染好 / 坏标签卡片', async () => {
    const w = await open()
    send(0, { kind: 'done', suggestions: result(), cached: false })
    await flushPromises()
    expect(w.text()).toContain('中路雕将')
    expect(w.text()).toContain('兵线漂泊')
    w.unmount()
  })

  it('error：请求失败显示原因，格式异常显示重新生成提示', async () => {
    const w = await open()
    send(0, { kind: 'error', message: '首响应超时', parseError: false })
    await flushPromises()
    expect(w.text()).toContain('AI 暂时不可用')
    expect(w.text()).toContain('首响应超时')
    w.unmount()

    const w2 = await open()
    send(1, { kind: 'error', message: 'x', parseError: true })
    await flushPromises()
    expect(w2.text()).toContain('AI 输出格式异常')
    w2.unmount()
  })

  it('采用：save_tag_configs 合并已有标签，并标记已采用', async () => {
    const w = await open()
    send(0, { kind: 'done', suggestions: result({ bad: [] }), cached: false })
    await flushPromises()
    const adoptBtn = w.findAll('button').find(b => b.text().trim() === '采用')!
    await adoptBtn.trigger('click')
    await flushPromises()
    expect(tauri.saved).toHaveLength(1)
    const configs = tauri.saved[0] as Array<{ id: string; adopted?: boolean }>
    expect(configs.map(c => c.id)).toEqual(['existing', 'g1'])
    expect(configs[1]).not.toHaveProperty('adopted')
    expect(tauri.adoptedCalls).toEqual(['g1'])
    expect(w.emitted('adopted')).toHaveLength(1)
    expect(w.text()).toContain('已采用')
    w.unmount()
  })

  it('重新生成：强制刷新；在飞时先取消旧请求，旧通道的迟到事件被丢弃', async () => {
    const w = await open()
    const oldId = tauri.suggestCalls[0].requestId
    // 先收到一个事件：取消只发一次，不留 500ms 补发定时器污染后续用例
    send(0, { kind: 'stage1Done' })
    const refresh = w.findAll('button').find(b => b.text().includes('重新生成'))!
    await refresh.trigger('click')
    await flushPromises()
    expect(tauri.cancelCalls).toEqual([oldId])
    expect(tauri.suggestCalls).toHaveLength(2)
    expect(tauri.suggestCalls[1].force).toBe(true)
    send(0, { kind: 'done', suggestions: result(), cached: false })
    await flushPromises()
    expect(w.text()).not.toContain('中路雕将')
    send(1, { kind: 'insufficient', gameCount: 2 })
    await flushPromises()
    expect(w.text()).toContain('近期对局太少（2 局）')
    w.unmount()
  })

  it('关弹窗：取消在飞请求，未收到事件则 500ms 后补发；迟到事件丢弃；重开重新请求', async () => {
    vi.useFakeTimers()
    const w = mount(AISuggestModal, { props: { show: true }, global: { stubs } })
    await flushPromises()
    const id = tauri.suggestCalls[0].requestId
    await w.setProps({ show: false })
    expect(tauri.cancelCalls).toEqual([id])
    vi.advanceTimersByTime(500)
    expect(tauri.cancelCalls).toEqual([id, id])
    send(0, { kind: 'done', suggestions: result(), cached: false })
    await w.setProps({ show: true })
    await flushPromises()
    expect(tauri.suggestCalls).toHaveLength(2)
    expect(w.text()).not.toContain('中路雕将')
    w.unmount()
  })

  it('已收到事件后关闭：只取消一次；已有结果重开不再请求', async () => {
    vi.useFakeTimers()
    const w = mount(AISuggestModal, { props: { show: true }, global: { stubs } })
    await flushPromises()
    send(0, { kind: 'stage1Done' })
    await w.setProps({ show: false })
    vi.advanceTimersByTime(500)
    expect(tauri.cancelCalls).toHaveLength(1)

    await w.setProps({ show: true })
    await flushPromises()
    send(1, { kind: 'done', suggestions: result(), cached: false })
    await w.setProps({ show: false })
    await w.setProps({ show: true })
    await flushPromises()
    expect(tauri.suggestCalls).toHaveLength(2)
    expect(tauri.cancelCalls).toHaveLength(1)
    w.unmount()
  })

  it('卸载时取消在飞请求（未收到事件则 500ms 后补发）', async () => {
    vi.useFakeTimers()
    const w = mount(AISuggestModal, { props: { show: true }, global: { stubs } })
    await flushPromises()
    const id = tauri.suggestCalls[0].requestId
    w.unmount()
    expect(tauri.cancelCalls).toEqual([id])
    vi.advanceTimersByTime(500)
    expect(tauri.cancelCalls).toEqual([id, id])
  })

  it('invoke 返回却没有终止事件：1.5 秒后报错并结束加载', async () => {
    vi.useFakeTimers()
    tauri.suggestMode = 'resolve'
    const w = mount(AISuggestModal, { props: { show: true }, global: { stubs } })
    await flushPromises()
    expect(w.text()).toContain('AI 分析中')
    vi.advanceTimersByTime(1500)
    await flushPromises()
    expect(w.text()).toContain('AI 标签建议意外中断，请重试')
    w.unmount()
  })

  it('invoke 被拒：报错', async () => {
    tauri.suggestMode = 'reject'
    const w = await open()
    expect(w.text()).toContain('boom-invoke')
    w.unmount()
  })
  it('过期事件：旧请求的回调在代次作废后仍被调用也忽略', async () => {
    const w = await open()
    // 重跑前抓住旧请求的「活」回调（绕过摘回调，只靠 runToken 自我作废）
    const staleHandler = tauri.suggestCalls[0].channel.onmessage
    send(0, { kind: 'stage1Done' }) // 已收到事件：取消不留补发定时器
    const refresh = w.findAll('button').find(b => b.text().includes('重新生成'))!
    await refresh.trigger('click')
    await flushPromises()
    expect(tauri.suggestCalls).toHaveLength(2)
    staleHandler({ kind: 'done', suggestions: result(), cached: false })
    await flushPromises()
    expect(w.text()).not.toContain('中路雕将')
    expect(w.find('[data-test="tag-suggest-loading"]').exists()).toBe(true)
    send(1, { kind: 'insufficient', gameCount: 4 })
    await flushPromises()
    expect(w.text()).toContain('近期对局太少（4 局）')
    w.unmount()
  })

  it('invoke 返回后、1.5 秒窗口内收到 done：显示结果且不再报中断', async () => {
    vi.useFakeTimers()
    tauri.suggestMode = 'resolve'
    const w = mount(AISuggestModal, { props: { show: true }, global: { stubs } })
    await flushPromises()
    vi.advanceTimersByTime(1000)
    send(0, { kind: 'done', suggestions: result(), cached: true })
    await flushPromises()
    expect(w.text()).toContain('中路雕将')
    vi.advanceTimersByTime(2000)
    await flushPromises()
    expect(w.text()).toContain('中路雕将')
    expect(w.text()).not.toContain('意外中断')
    expect(vi.getTimerCount()).toBe(0)
    w.unmount()
  })

  it('保存失败：不标记已采用、不通知刷新', async () => {
    const errSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    tauri.saveFails = true
    const w = await open()
    send(0, { kind: 'done', suggestions: result({ bad: [] }), cached: false })
    await flushPromises()
    const adoptBtn = w.findAll('button').find(b => b.text().trim() === '采用')!
    await adoptBtn.trigger('click')
    await flushPromises()
    expect(tauri.adoptedCalls).toEqual([])
    expect(w.emitted('adopted')).toBeUndefined()
    expect(w.text()).not.toContain('已采用')
    expect(errSpy).toHaveBeenCalled()
    errSpy.mockRestore()
    w.unmount()
  })
})
