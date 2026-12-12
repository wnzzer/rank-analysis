import { describe, it, expect, vi, beforeEach } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { getConfigByIpc } from '../../ipc'
import { BUILTIN_DEFAULT_MODEL, prewarmAi } from '../modelConfig'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('../../ipc', () => ({ getConfigByIpc: vi.fn() }))

const mockInvoke = invoke as ReturnType<typeof vi.fn>
const mockGetConfig = getConfigByIpc as ReturnType<typeof vi.fn>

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
    expect(BUILTIN_DEFAULT_MODEL).toBe('deepseek-v4.1-flash-1017')
  })
})
