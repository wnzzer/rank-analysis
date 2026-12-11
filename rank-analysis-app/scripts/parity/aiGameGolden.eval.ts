/**
 * 局内 / 选人 AI 分析迁 Rust（3c-1）对拍 · TS 黄金生成（临时脚本，计划 Task 8 随 TS 提示词删除）。
 *
 * 输入：AIG_IN 下每个 <名>.input.json（Rust `examples/ai_game_parity -- --emit-inputs` 写出）
 *   { name, session: SessionData, io: { championNames, metas, counters, patchNotes, notes, useNotes } }
 * 输出：AIG_OUT/<名>.golden.json
 *   { version: 1, kind: 'ai-game-prompt', name, input: { session, io },
 *     expected: { branch, opggMode, modelCall: { scene, fallback, sceneOnly }, system, user } }
 * 走生产入口：phase === 'ChampSelect' → analyzeChampSelectWithAIStream，否则 analyzeGameWithAIStream(…, 'team', …)；
 * opggMode = queueIdToOpggMode(queueId)（同 Gaming.vue）。IO 全部按 io 字段 mock。
 *
 * 用法（rank-analysis-app/ 下）：
 *   AIG_IN=<目录> AIG_OUT=<目录> npx vitest run --config scripts/parity/vitest.parity.config.ts scripts/parity/aiGameGolden.eval.ts
 */
import { describe, it, expect, vi } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'

interface FixtureIo {
  championNames: Record<string, string>
  metas: Record<string, unknown>
  counters: Record<string, unknown[]>
  patchNotes: Record<string, unknown>
  notes: Record<string, { note?: string; label?: string; deleted?: boolean }> | null
  useNotes: boolean | null
}

const state = vi.hoisted(() => {
  const s = {
    io: null as FixtureIo | null,
    modelCalls: [] as Array<{ scene: string; fallback: string; sceneOnly: boolean }>,
    streams: [] as Array<{ prompt: string; systemPrompt: string; model: string | undefined }>,
    cur(): FixtureIo {
      if (!s.io) throw new Error('当前用例的 io 未设置')
      return s.io
    }
  }
  return s
})

vi.mock('@tauri-apps/api/core', () => ({ invoke: async () => null, Channel: class {} }))

vi.mock('@renderer/services/ai/champion-names', () => ({
  loadChampionNames: async () => {},
  getChampionName: (id: number) => state.cur().championNames[String(id)] || `英雄${id}`,
  getChampionAlias: () => null
}))

vi.mock('@renderer/services/opgg', async importOriginal => {
  const actual = await importOriginal<typeof import('@renderer/services/opgg')>()
  return {
    ...actual,
    getChampionMeta: async (_mode: string, id: number) => state.cur().metas[String(id)] ?? null,
    getLaneCounters: async (_mode: string, ids: number[]) => {
      const out: Record<number, unknown[]> = {}
      for (const id of ids) {
        const list = state.cur().counters[String(id)]
        if (list) out[id] = list
      }
      return out
    }
  }
})

vi.mock('@renderer/services/patchNotes', () => ({
  getChampionPatchNote: async (id: number) => state.cur().patchNotes[String(id)] ?? null
}))

// 同 store.getNote：墓碑视为无备注
vi.mock('@renderer/pinia/playerNotes', () => ({
  usePlayerNotesStore: () => ({
    getNote: (puuid: string) => {
      const note = state.cur().notes?.[puuid]
      return note && !note.deleted ? note : undefined
    }
  })
}))

vi.mock('@renderer/services/ipc', () => ({
  getConfigByIpc: async (key: string) =>
    key === 'aiUsePlayerNotes' ? (state.cur().useNotes ?? undefined) : undefined,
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
    requestAIContentStream: async (
      prompt: string,
      callbacks: { onDone: () => void },
      systemPrompt: string,
      model?: string
    ) => {
      state.streams.push({ prompt, systemPrompt, model })
      callbacks.onDone()
    }
  }
})

import {
  analyzeChampSelectWithAIStream,
  analyzeGameWithAIStream
} from '@renderer/services/ai/index'
import { queueIdToOpggMode } from '@renderer/services/opgg'
import type { SessionData } from '@renderer/types/domain/gaming'

const VERSION = 1
const MODEL = 'model-under-test'

describe('局内 / 选人提示词黄金', () => {
  it('按合成输入生成黄金', async () => {
    const inDir = process.env.AIG_IN
    const outDir = process.env.AIG_OUT
    if (!inDir || !outDir) throw new Error('需要 AIG_IN 与 AIG_OUT')
    const files = fs
      .readdirSync(inDir)
      .filter(f => f.endsWith('.input.json'))
      .sort()
    expect(files.length).toBeGreaterThan(0)
    fs.mkdirSync(outDir, { recursive: true })
    for (const file of files) {
      const input = JSON.parse(fs.readFileSync(path.join(inDir, file), 'utf8')) as {
        name: string
        session: SessionData
        io: FixtureIo
      }
      state.io = input.io
      state.modelCalls = []
      state.streams = []
      const errors: string[] = []
      const callbacks = {
        onChunk: () => {},
        onDone: () => {},
        onError: (e: string) => void errors.push(e)
      }
      const opggMode = queueIdToOpggMode(input.session.queueId)
      const branch = input.session.phase === 'ChampSelect' ? 'champSelect' : 'inGame'
      if (branch === 'champSelect') {
        await analyzeChampSelectWithAIStream(input.session, opggMode, callbacks)
      } else {
        await analyzeGameWithAIStream(input.session, 'team', callbacks, { opggMode })
      }
      expect(errors, input.name).toEqual([])
      expect(state.modelCalls, input.name).toHaveLength(1)
      expect(state.streams, input.name).toHaveLength(1)
      const stream = state.streams[0]
      expect(stream.model, input.name).toBe(MODEL)
      const golden = {
        version: VERSION,
        kind: 'ai-game-prompt',
        name: input.name,
        input: { session: input.session, io: input.io },
        expected: {
          branch,
          opggMode,
          modelCall: state.modelCalls[0],
          system: stream.systemPrompt,
          user: stream.prompt
        }
      }
      fs.writeFileSync(path.join(outDir, `${input.name}.golden.json`), JSON.stringify(golden))
    }
    console.log(`共 ${files.length} 份黄金`)
  })
})
