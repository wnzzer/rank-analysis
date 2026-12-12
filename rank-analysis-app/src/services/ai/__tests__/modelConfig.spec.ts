/**
 * modelConfig：resolveModel 是 Rust `resolve_ai_model` 的薄封装（取值顺序的测试在 Rust `ai_model`），
 * prewarmAi 只在选了 Claude 时预热。
 */
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { getConfigByIpc } from '../../ipc'
import { BUILTIN_DEFAULT_MODEL, prewarmAi, resolveModel } from '../modelConfig'
import { STAGE2_MODEL } from '../../ai/matchDetail/critique'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('../../ipc', () => ({ getConfigByIpc: vi.fn() }))

const mockInvoke = invoke as ReturnType<typeof vi.fn>
const mockGetConfig = getConfigByIpc as ReturnType<typeof vi.fn>

describe('resolveModel（Rust resolve_ai_model 的薄封装）', () => {
  beforeEach(() => {
    mockInvoke.mockReset()
    mockGetConfig.mockReset()
  })

  it('把场景、兜底与 sceneOnly 原样交给 Rust，返回它的结果', async () => {
    mockInvoke.mockResolvedValue('qwen-plus')
    expect(await resolveModel('tagSuggest', 'x')).toBe('qwen-plus')
    expect(mockInvoke).toHaveBeenCalledWith('resolve_ai_model', {
      scene: 'tagSuggest',
      fallback: 'x',
      sceneOnly: false
    })
    await resolveModel('labelRebuttal', 'qwen4-max', { sceneOnly: true })
    expect(mockInvoke).toHaveBeenLastCalledWith('resolve_ai_model', {
      scene: 'labelRebuttal',
      fallback: 'qwen4-max',
      sceneOnly: true
    })
  })

  it('每次都问 Rust（前端不缓存，远程切换能到达长时间挂着的客户端）', async () => {
    mockInvoke.mockResolvedValueOnce('old').mockResolvedValueOnce('new')
    expect(await resolveModel('inGame', 'x')).toBe('old')
    expect(await resolveModel('inGame', 'x')).toBe('new')
  })

  it('自定义接入点没填默认模型时 Rust 返回空串：原样透传（stream.ts 会报「请先填写」）', async () => {
    mockInvoke.mockResolvedValue('')
    expect(await resolveModel('inGame', 'builtin')).toBe('')
  })

  it('IPC 失败（含同步抛错）或返回非字符串时回落调用方给的内置模型', async () => {
    mockInvoke.mockRejectedValueOnce(new Error('ipc down'))
    expect(await resolveModel('inGame', 'builtin')).toBe('builtin')
    mockInvoke.mockImplementationOnce(() => {
      throw new Error('not tauri')
    })
    expect(await resolveModel('inGame', 'builtin')).toBe('builtin')
    mockInvoke.mockResolvedValueOnce(42)
    expect(await resolveModel('inGame', 'builtin')).toBe('builtin')
  })
})

describe('prewarmAi', () => {
  const flush = () => new Promise(r => setTimeout(r, 0))

  beforeEach(() => {
    mockInvoke.mockReset()
    mockGetConfig.mockReset()
  })

  it('should warm relay connection only when provider is claude', async () => {
    mockGetConfig.mockResolvedValue('claude')
    mockInvoke.mockResolvedValue(undefined)
    prewarmAi()
    await flush()
    expect(mockInvoke).toHaveBeenCalledWith('prewarm_claude_relay')

    mockInvoke.mockReset()
    mockGetConfig.mockResolvedValue('dashscope')
    prewarmAi()
    await flush()
    expect(mockInvoke).not.toHaveBeenCalled()
  })

  it('should swallow failures', async () => {
    mockGetConfig.mockResolvedValue('claude')
    mockInvoke.mockRejectedValue(new Error('relay down'))
    expect(() => prewarmAi()).not.toThrow()
    await flush()
  })
})

describe('调用点字面量（Rust 侧有副本）', () => {
  // Rust ai_review 的 MATCH_CRITIQUE_* 与 ai_model::AI_SCENES 的 matchCritique / inGame / champSelect 行
  // 是这些值的字面量副本；这里改了，Rust 那边要同步改
  it('should keep the values the Rust side hard-codes', () => {
    expect(STAGE2_MODEL).toBe('deepseek-v4.1-flash-1017')
    expect(BUILTIN_DEFAULT_MODEL).toBe('deepseek-v4.1-flash-1017')
  })
})
