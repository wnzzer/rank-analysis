/**
 * 对局搜索迁 Rust（3c-2）对拍 · TS 黄金生成（临时脚本，计划 Task 8 随 TS 删除）。
 *
 * 输入：AS_IN/<名>.input.json（Rust `examples/ai_search_parity -- --emit-inputs` 写出）
 *   { name, input: { text, today, champions, modes, output: { kind: 'ok', content } | { kind: 'err', error } } }
 * 输出：AS_OUT/<名>.golden.json
 *   { version: 1, kind: 'ai-search', name, input,
 *     expected: { modelCall: { scene, fallback, sceneOnly }, request: { user, system, jsonMode },
 *                 outcome: { query } | { error } } }
 * 走生产入口 parseMatchQuery：英雄 / 队列 / 模型 / 请求全部 mock，「今天」用假时钟钉到 input.today 正午 UTC。
 *
 * 用法（rank-analysis-app/ 下）：
 *   AS_IN=<目录> AS_OUT=<目录> npx vitest run --config scripts/parity/vitest.parity.config.ts scripts/parity/aiSearchGolden.eval.ts
 */
import { describe, it, expect, vi } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'

interface SearchCase {
  text: string
  today: string
  champions: unknown[]
  modes: Array<{ label: string; value: number }>
  output: { kind: 'ok'; content: string } | { kind: 'err'; error: string }
}

const state = vi.hoisted(() => {
  const s = {
    cur: null as SearchCase | null,
    modelCalls: [] as Array<{ scene: string; fallback: string; sceneOnly: boolean }>,
    requests: [] as Array<{ user: string; system: string; jsonMode: boolean }>,
    get(): SearchCase {
      if (!s.cur) throw new Error('当前用例未设置')
      return s.cur
    }
  }
  return s
})

vi.mock('@tauri-apps/api/core', () => ({
  invoke: async (cmd: string) => {
    if (cmd === 'get_champion_options') return state.get().champions
    throw new Error(`unexpected ${cmd}`)
  },
  Channel: class {}
}))

vi.mock('@renderer/services/ipc', () => ({
  getGameModesByIpc: async () => state.get().modes,
  getConfigByIpc: async () => undefined,
  putConfigByIpc: async () => {}
}))

vi.mock('@renderer/services/ai/modelConfig', async importOriginal => {
  const actual = await importOriginal<typeof import('@renderer/services/ai/modelConfig')>()
  return {
    ...actual,
    resolveModel: async (scene: string, fallback: string, opts?: { sceneOnly?: boolean }) => {
      state.modelCalls.push({ scene, fallback, sceneOnly: opts?.sceneOnly ?? false })
      return 'model-under-test'
    }
  }
})

vi.mock('@renderer/services/ai/stream', async importOriginal => {
  const actual = await importOriginal<typeof import('@renderer/services/ai/stream')>()
  return {
    ...actual,
    requestAIContent: async (
      user: string,
      _cacheKey: string,
      system: string,
      model: string | undefined,
      opts: { jsonMode?: boolean } = {}
    ) => {
      if (model !== 'model-under-test') throw new Error('请求没用场景解析出的模型')
      state.requests.push({ user, system, jsonMode: opts.jsonMode ?? false })
      const out = state.get().output
      return out.kind === 'ok'
        ? { success: true, content: out.content }
        : { success: false, error: out.error }
    }
  }
})

import {
  parseMatchQuery,
  __resetParseCachesForTests
} from '@renderer/services/ai/matchSearch/parse'

const VERSION = 1

describe('对局搜索黄金', () => {
  it('按合成输入生成黄金', async () => {
    const inDir = process.env.AS_IN
    const outDir = process.env.AS_OUT
    if (!inDir || !outDir) throw new Error('需要 AS_IN 与 AS_OUT')
    const files = fs
      .readdirSync(inDir)
      .filter(f => f.endsWith('.input.json'))
      .sort()
    expect(files.length).toBeGreaterThan(0)
    fs.mkdirSync(outDir, { recursive: true })
    vi.useFakeTimers({ toFake: ['Date'] })
    try {
      for (const file of files) {
        const { name, input } = JSON.parse(fs.readFileSync(path.join(inDir, file), 'utf8')) as {
          name: string
          input: SearchCase
        }
        state.cur = input
        state.modelCalls = []
        state.requests = []
        __resetParseCachesForTests()
        vi.setSystemTime(new Date(`${input.today}T12:00:00.000Z`))
        let outcome: { query: unknown } | { error: string }
        try {
          outcome = { query: await parseMatchQuery(input.text) }
        } catch (e) {
          outcome = { error: (e as Error).message }
        }
        expect(state.modelCalls, name).toHaveLength(1)
        expect(state.requests, name).toHaveLength(1)
        const golden = {
          version: VERSION,
          kind: 'ai-search',
          name,
          input,
          expected: { modelCall: state.modelCalls[0], request: state.requests[0], outcome }
        }
        fs.writeFileSync(path.join(outDir, `${name}.golden.json`), JSON.stringify(golden))
      }
    } finally {
      vi.useRealTimers()
    }
    console.log(`共 ${files.length} 份黄金`)
  })
})
