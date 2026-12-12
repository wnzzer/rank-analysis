/**
 * 用户改过的模型的读写（loadAiModels / saveModelOverride）、设置页数据（loadModelSettings /
 * explainSceneModels）与调用点字面量。取值顺序本身在 Rust `ai_model`（pick_model / explain_scene_models）测。
 */
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import {
  BUILTIN_DEFAULT_MODEL,
  explainSceneModels,
  loadAiModels,
  loadModelSettings,
  saveModelOverride
} from '../modelConfig'
import { REBUTTAL_MODEL } from '../review/rebuttal'
import { DEFAULT_MODEL } from '../stream'

const store = vi.hoisted(() => ({ config: new Map<string, unknown>() }))

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), Channel: class {} }))
vi.mock('../../ipc', () => ({
  getConfigByIpc: async (k: string) => store.config.get(k),
  putConfigByIpc: async (k: string, v: unknown) => void store.config.set(k, v)
}))

const mockInvoke = invoke as ReturnType<typeof vi.fn>

const ROWS = [
  { key: 'inGame', label: '对局中分析', model: 'remote-default', source: 'recommended' }
]

beforeEach(() => {
  store.config.clear()
  mockInvoke.mockReset()
  mockInvoke.mockImplementation(async (cmd: string) => {
    if (cmd === 'get_ai_config') return { schemaVersion: 1, models: { default: 'remote-default' } }
    if (cmd === 'explain_ai_models') return ROWS
    return undefined
  })
})

describe('loadAiModels', () => {
  it('存储里的东西形状不对：当作没改过', async () => {
    for (const junk of ['oops', 42, ['a'], { dashscope: 'nope', custom: [1] }, null]) {
      store.config.set('aiModels', junk)
      expect(await loadAiModels()).toEqual({ dashscope: {}, custom: {} })
    }
  })

  it('只留非空字符串并去首尾空白', async () => {
    store.config.set('aiModels', { dashscope: { default: '  ', inGame: ' x ' }, custom: { a: 1 } })
    expect(await loadAiModels()).toEqual({ dashscope: { inGame: 'x' }, custom: {} })
  })
})

describe('saveModelOverride', () => {
  it('只存改过的值；清空即删除；两边互不影响', async () => {
    await saveModelOverride('dashscope', 'default', ' my-default ')
    await saveModelOverride('custom', 'inGame', 'gpt-x')
    expect(store.config.get('aiModels')).toEqual({
      dashscope: { default: 'my-default' },
      custom: { inGame: 'gpt-x' }
    })

    const after = await saveModelOverride('dashscope', 'default', '  ')
    expect(after).toEqual({ dashscope: {}, custom: { inGame: 'gpt-x' } })
    expect(await loadAiModels()).toEqual(after)
  })
})

describe('设置页的数据', () => {
  it('loadModelSettings：推荐默认模型取远程 default', async () => {
    store.config.set('aiModels', { dashscope: { champSelect: 'my-cs' } })
    const settings = await loadModelSettings()
    expect(settings).toEqual({
      models: { dashscope: { champSelect: 'my-cs' }, custom: {} },
      recommendedDefault: 'remote-default'
    })
  })

  it('远程配置拉不到时推荐默认模型是代码内置值', async () => {
    mockInvoke.mockRejectedValue(new Error('ipc down'))
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    expect((await loadModelSettings()).recommendedDefault).toBe(BUILTIN_DEFAULT_MODEL)
  })

  it('explainSceneModels：按服务问 Rust；IPC 失败为空表', async () => {
    expect(await explainSceneModels('custom')).toEqual(ROWS)
    expect(mockInvoke).toHaveBeenCalledWith('explain_ai_models', { provider: 'custom' })
    mockInvoke.mockRejectedValue(new Error('ipc down'))
    expect(await explainSceneModels('dashscope')).toEqual([])
  })

  it('调用点字面量与 Rust ai_model::AI_SCENES 的副本一致', () => {
    // 表在 Rust；TS 调用点各自传 fallback，两边漂移会让设置页说一套、实际做一套
    expect(DEFAULT_MODEL).toBe(BUILTIN_DEFAULT_MODEL)
    expect(REBUTTAL_MODEL).toBe('qwen4-max')
  })
})
