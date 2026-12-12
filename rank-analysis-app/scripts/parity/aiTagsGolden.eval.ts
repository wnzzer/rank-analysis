/**
 * 标签建议迁 Rust（3c-2）对拍 · TS 黄金生成（临时脚本，计划 Task 9 随 TS 删除）。
 *
 * 输入：AT_IN/<名>.input.json（Rust `examples/ai_tags_parity -- --emit-inputs` 写出）
 *   { name, input: { puuid, games, modes, goodSeed, badSeed, recent, stage1: StageOutput[], stage2: StageOutput | null } }
 *   StageOutput = { kind: 'ok', chunks: string[] } | { kind: 'err', error: string }
 * 输出：AT_OUT/<名>.golden.json 与 AT_OUT/vocab.golden.json（格式见计划 Task 7）
 * 走生产入口 requestTagSuggestions(false)：战绩 / 模式 / 模型 / 两阶段请求 / 抽样种子全部 mock；
 * node 环境没有 sessionStorage，用内存垫片（反重复与结果缓存照常读写）。
 *
 * 用法（rank-analysis-app/ 下）：
 *   AT_IN=<目录> AT_OUT=<目录> npx vitest run --config scripts/parity/vitest.parity.config.ts scripts/parity/aiTagsGolden.eval.ts
 */
import { describe, it, expect, vi } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'

type StageOutput = { kind: 'ok'; chunks: string[] } | { kind: 'err'; error: string }

interface TagCase {
  puuid: string
  games: unknown[]
  modes: Array<{ label: string; value: number }>
  goodSeed: number
  badSeed: number
  recent: string[][]
  stage1: StageOutput[]
  stage2: StageOutput | null
}

interface Call {
  system: string
  user: string
  jsonMode: boolean
}

const state = vi.hoisted(() => {
  class MemoryStorage {
    private m = new Map<string, string>()
    get length(): number {
      return this.m.size
    }
    key(i: number): string | null {
      return [...this.m.keys()][i] ?? null
    }
    getItem(k: string): string | null {
      return this.m.has(k) ? (this.m.get(k) as string) : null
    }
    setItem(k: string, v: string): void {
      this.m.set(k, String(v))
    }
    removeItem(k: string): void {
      this.m.delete(k)
    }
    clear(): void {
      this.m.clear()
    }
  }
  ;(globalThis as unknown as { sessionStorage: MemoryStorage }).sessionStorage = new MemoryStorage()
  const s = {
    cur: null as TagCase | null,
    stage1: [] as StageOutput[],
    seeds: [] as number[],
    modelCalls: [] as Array<{ scene: string; fallback: string; sceneOnly: boolean }>,
    stage1Calls: [] as Call[],
    stage2Calls: [] as Call[],
    historyArgs: [] as unknown[],
    get(): TagCase {
      if (!s.cur) throw new Error('当前用例未设置')
      return s.cur
    }
  }
  return s
})

vi.mock('@tauri-apps/api/core', () => ({
  invoke: async (cmd: string, args?: unknown) => {
    const c = state.get()
    if (cmd === 'get_my_summoner') return { puuid: c.puuid }
    if (cmd === 'get_game_modes') return c.modes
    if (cmd === 'get_match_history_by_puuid') {
      state.historyArgs.push(args)
      return { games: { games: c.games } }
    }
    throw new Error(`unexpected ${cmd}`)
  },
  Channel: class {}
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
      if (model !== 'model-under-test') throw new Error('阶段 1 没用场景解析出的模型')
      state.stage1Calls.push({ system, user, jsonMode: opts.jsonMode ?? false })
      const out = state.stage1.shift()
      if (!out) throw new Error('阶段 1 输出不够用')
      return out.kind === 'ok'
        ? { success: true, content: out.chunks.join('') }
        : { success: false, error: out.error }
    },
    requestAIContentStream: async (
      user: string,
      cb: { onChunk: (c: string) => void; onDone: () => void; onError: (e: string) => void },
      system: string,
      model: string | undefined,
      opts: { jsonMode?: boolean } = {}
    ) => {
      if (model !== 'model-under-test') throw new Error('阶段 2 没用场景解析出的模型')
      state.stage2Calls.push({ system, user, jsonMode: opts.jsonMode ?? false })
      const out = state.get().stage2
      if (!out) throw new Error('阶段 2 输出缺失')
      if (out.kind === 'ok') {
        for (const c of out.chunks) cb.onChunk(c)
        cb.onDone()
      } else {
        cb.onError(out.error)
      }
    }
  }
})

vi.mock('@renderer/services/ai/tagSuggest/vocab/sampler', async importOriginal => {
  const actual =
    await importOriginal<typeof import('@renderer/services/ai/tagSuggest/vocab/sampler')>()
  return {
    ...actual,
    sampleVocab: (
      vocab: Parameters<typeof actual.sampleVocab>[0],
      opts: Parameters<typeof actual.sampleVocab>[1] = {}
    ) => {
      const seed = state.seeds.shift()
      if (seed === undefined) throw new Error('抽样种子不够用')
      return actual.sampleVocab(vocab, { ...opts, seed })
    }
  }
})

import {
  requestTagSuggestions,
  getCacheKey,
  __resetModuleStateForTests
} from '@renderer/services/ai/tagSuggest'
import { DEDUP_KEY_PREFIX } from '@renderer/services/ai/tagSuggest/vocab/deduplicator'
import { GOOD_VOCAB } from '@renderer/services/ai/tagSuggest/vocab/good'
import { BAD_VOCAB } from '@renderer/services/ai/tagSuggest/vocab/bad'
import type { TagSuggestion } from '@renderer/types/tagSuggest'

const VERSION = 1

/** 去掉随机的 id（Rust 侧另行校验 id 非空且唯一） */
function strip(s: TagSuggestion): Omit<TagSuggestion, 'id'> {
  const { id: _id, ...rest } = s
  return rest
}

describe('标签建议黄金', () => {
  it('按合成输入生成黄金', async () => {
    const inDir = process.env.AT_IN
    const outDir = process.env.AT_OUT
    if (!inDir || !outDir) throw new Error('需要 AT_IN 与 AT_OUT')
    const files = fs
      .readdirSync(inDir)
      .filter(f => f.endsWith('.input.json'))
      .sort()
    expect(files.length).toBeGreaterThan(0)
    fs.mkdirSync(outDir, { recursive: true })
    for (const file of files) {
      const { name, input } = JSON.parse(fs.readFileSync(path.join(inDir, file), 'utf8')) as {
        name: string
        input: TagCase
      }
      state.cur = input
      state.stage1 = [...input.stage1]
      state.seeds = [input.goodSeed, input.badSeed]
      state.modelCalls = []
      state.stage1Calls = []
      state.stage2Calls = []
      state.historyArgs = []
      sessionStorage.clear()
      __resetModuleStateForTests()
      if (input.recent.length > 0) {
        sessionStorage.setItem(`${DEDUP_KEY_PREFIX}${input.puuid}`, JSON.stringify(input.recent))
      }
      const r = await requestTagSuggestions(false)
      expect(state.historyArgs, name).toEqual([{ puuid: input.puuid, begIndex: 0, endIndex: 19 }])
      expect(state.modelCalls.length, name).toBeLessThanOrEqual(1)
      expect(state.stage2Calls.length, name).toBeLessThanOrEqual(1)
      const outcome =
        r.kind === 'ok'
          ? {
              kind: 'ok',
              good: r.result.good.map(strip),
              bad: r.result.bad.map(strip),
              droppedCount: r.result.droppedCount
            }
          : r.kind === 'insufficient'
            ? { kind: 'insufficient', gameCount: r.gameCount }
            : r.kind === 'aiError'
              ? { kind: 'aiError', error: r.error }
              : { kind: 'parseError' }
      const recentRaw = sessionStorage.getItem(`${DEDUP_KEY_PREFIX}${input.puuid}`)
      const golden = {
        version: VERSION,
        kind: 'ai-tags',
        name,
        input,
        expected: {
          modelCall: state.modelCalls[0] ?? null,
          stage1Calls: state.stage1Calls,
          stage2Call: state.stage2Calls[0] ?? null,
          outcome,
          recentAfter: recentRaw ? JSON.parse(recentRaw) : [],
          cached: sessionStorage.getItem(getCacheKey(input.puuid)) !== null
        }
      }
      fs.writeFileSync(path.join(outDir, `${name}.golden.json`), JSON.stringify(golden))
    }
    console.log(`共 ${files.length} 份黄金`)
  })

  it('词库与抽样黄金', async () => {
    const outDir = process.env.AT_OUT
    if (!outDir) throw new Error('需要 AT_OUT')
    const actual = await vi.importActual<
      typeof import('@renderer/services/ai/tagSuggest/vocab/sampler')
    >('@renderer/services/ai/tagSuggest/vocab/sampler')
    const specs: Array<{ which: 'good' | 'bad'; seed: number; count: number | null }> = [
      { which: 'good', seed: 1, count: null },
      { which: 'good', seed: 42, count: 30 },
      { which: 'bad', seed: 7, count: 40 },
      { which: 'bad', seed: 2147483646, count: null },
      { which: 'good', seed: 0, count: null },
      { which: 'bad', seed: 123456789, count: 100 }
    ]
    const samples = specs.map(s => ({
      ...s,
      out: actual.sampleVocab(
        s.which === 'good' ? GOOD_VOCAB : BAD_VOCAB,
        s.count === null ? { seed: s.seed } : { seed: s.seed, count: s.count }
      )
    }))
    fs.mkdirSync(outDir, { recursive: true })
    fs.writeFileSync(
      path.join(outDir, 'vocab.golden.json'),
      JSON.stringify({
        version: VERSION,
        kind: 'ai-tags-vocab',
        good: Object.entries(GOOD_VOCAB),
        bad: Object.entries(BAD_VOCAB),
        samples
      })
    )
    console.log(`词库黄金：${samples.length} 组抽样`)
  })
})
