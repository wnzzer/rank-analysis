/**
 * Rust 对局分析对拍 · SGP 评分黄金生成（临时脚本，子项目 2 删除）。
 *
 * 口径 = 基线管线 scripts/baseline/corpus.ts#toScoringInputs（分路取 SUMMARY 原值、不推断；mapId 有分路 11 否则 12；
 * 名字为空；有 slim 就算时间线段），对应 Rust match_analysis::scoring::score::scoring_inputs_from_summary。
 * 写 PARITY_OUT/<名>.golden.json：
 *   { version: 3, kind: 'sgp', name, input: { summary, slim }, expected: { deaths, metrics, scores } }
 * - scores = scorePlayers(toScoringInputs(summary, slim), { queueId, hasLanes: LANED_QUEUES.has(queueId) }, 入库基准)
 * - deaths / metrics：与 toScoringInputs 内部同一构造单独算出（它不导出中间量），并逐人断言一致；无 slim 时为 null
 * - summary 一律去掉 puuid 再写出
 *
 * 输入（三选一）：
 * - PARITY_SGP_RAW=<目录>：读 <目录>/games.jsonl（parseGamesJsonl 同口径）与 <目录>/details/<gameId>.json.gz，
 *   按文件顺序取前 PARITY_SGP_LIMIT（默认 300）局有可解析 DETAILS 的；名 = gameId
 * - PARITY_SGP_FROM_LCU=<LCU 黄金文件>：由其 input.game 的终局字段拼 SUMMARY（分路取 expected.snapshot 的 TS 分路）、
 *   expected.remappedTimeline 作 slim；名 = <LCU 黄金名>-sgp（入库匿名回归局专用）
 * - PARITY_FROM=golden + PARITY_IN=<目录>：只读其中 kind 为 sgp 的 *.golden.json，按 input 重新生成
 *
 * 用法（在 rank-analysis-app/ 下）：
 *   PARITY_SGP_RAW=scripts/baseline/raw PARITY_OUT=<输出目录> \
 *     npx vitest run --config scripts/parity/vitest.parity.config.ts scripts/parity/sgpGolden.eval.ts
 */
import { describe, it, expect } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'
import zlib from 'node:zlib'
import {
  LANED_QUEUES,
  parseGamesJsonl,
  toScoringInputs,
  type SummaryGame
} from '../baseline/corpus'
import { slimFromDetails, type RawDetailsJson } from '../baseline/slim'
import { attributeDeaths } from '@renderer/services/ai/shared/scoring/deathAttribution'
import { DEFAULT_SCORING_DATA } from '@renderer/services/ai/shared/scoring/match'
import { timelineMetrics } from '@renderer/services/ai/shared/scoring/metrics'
import { scorePlayers } from '@renderer/services/ai/shared/scoring/scorePlayers'
import type { RosterPlayer, SlimTimeline } from '@renderer/services/ai/shared/timeline/types'
import type { Game } from '@renderer/types/domain/match'

/** 黄金格式版本；与 golden.eval.ts、Rust match_analysis::parity::GOLDEN_VERSION 同步 */
const GOLDEN_VERSION = 3
const DEFAULT_LIMIT = 300

/** 一局 SGP 输入 */
interface SgpInput {
  name: string
  summary: SummaryGame
  slim: SlimTimeline | null
}

/** P3 期望值（toScoringInputs 口径） */
function sgpExpected({ summary: g, slim }: SgpInput): unknown {
  const hasLanes = LANED_QUEUES.has(g.queueId)
  const inputs = toScoringInputs(g, slim)
  const roster: RosterPlayer[] = g.participants.map(p => ({
    participantId: p.participantId,
    teamId: p.teamId,
    teamPosition: hasLanes ? (p.teamPosition ?? '') : '',
    champion: String(p.championId),
    name: ''
  }))
  const cardInput = slim
    ? { tl: slim, roster, hasLanes, hasItemBuild: true, mapId: hasLanes ? 11 : 12 }
    : null
  const deaths = cardInput ? attributeDeaths(cardInput) : null
  const metrics = cardInput && deaths ? timelineMetrics(cardInput, deaths, g.gameDuration) : null
  for (const p of inputs) {
    if (JSON.stringify(p.timeline) !== JSON.stringify(metrics?.[p.participantId] ?? null)) {
      throw new Error(`pid ${p.participantId} 的时间线指标与 toScoringInputs 不一致`)
    }
    const mine = deaths ? deaths.filter(d => d.victimId === p.participantId) : null
    if (JSON.stringify(p.deaths) !== JSON.stringify(mine)) {
      throw new Error(`pid ${p.participantId} 的阵亡归责与 toScoringInputs 不一致`)
    }
  }
  const scores = scorePlayers(inputs, { queueId: g.queueId, hasLanes }, DEFAULT_SCORING_DATA)
  return JSON.parse(JSON.stringify({ deaths, metrics, scores }))
}

/** 去掉 puuid（只用于采集去重，黄金不带个人标识） */
function anonymize(g: SummaryGame): SummaryGame {
  return {
    ...g,
    participants: g.participants.map(p => {
      const q = { ...p }
      delete q.puuid
      return q
    })
  }
}

/** PARITY_SGP_RAW：games.jsonl + details/ */
function fromRaw(dir: string, limit: number): SgpInput[] {
  const games = parseGamesJsonl(fs.readFileSync(path.join(dir, 'games.jsonl'), 'utf8'))
  const detailsDir = path.join(dir, 'details')
  const have = new Set(fs.existsSync(detailsDir) ? fs.readdirSync(detailsDir) : [])
  const out: SgpInput[] = []
  for (const g of games) {
    if (out.length >= limit) break
    const file = `${g.gameId}.json.gz`
    if (!have.has(file)) continue
    let slim: SlimTimeline
    try {
      const raw = JSON.parse(
        zlib.gunzipSync(fs.readFileSync(path.join(detailsDir, file))).toString('utf8')
      )
      slim = slimFromDetails((raw.json ?? raw) as RawDetailsJson)
    } catch {
      continue
    }
    out.push({ name: String(g.gameId), summary: g, slim })
  }
  return out
}

/** LCU 对局的终局字段（只声明用到的） */
type LcuStats = Record<string, number | boolean | undefined>

/**
 * PARITY_SGP_FROM_LCU：由 LCU 黄金合成一局 SUMMARY。participantId 已是 LCU 口径，slim 取 remap 后时间线；
 * 国服 LCU 战绩不带可信 teamPosition，「SGP 真值分路」取该黄金 TS 快照解析出的分路（expected.snapshot.players[].teamPosition）
 */
function fromLcuGolden(file: string): SgpInput {
  const golden = JSON.parse(fs.readFileSync(file, 'utf8'))
  const game = golden.input.game as Game
  const positionOf = new Map<number, string>(
    (
      golden.expected.snapshot.players as Array<{ participantId: number; teamPosition: string }>
    ).map(p => [p.participantId, p.teamPosition])
  )
  const participants = game.gameDetail?.participants?.length
    ? game.gameDetail.participants
    : game.participants
  const summary: SummaryGame = {
    gameId: game.gameId,
    platformId: 'TEST',
    queueId: game.queueId,
    gameDuration: game.gameDuration,
    gameVersion: '',
    participants: participants.map(p => {
      const s = p.stats as unknown as LcuStats
      const n = (k: string): number => Number(s[k] ?? 0)
      const opt = (k: string): number | undefined =>
        typeof s[k] === 'number' ? (s[k] as number) : undefined
      return {
        participantId: p.participantId,
        teamId: p.teamId,
        championId: p.championId,
        win: s.win === true,
        kills: n('kills'),
        deaths: n('deaths'),
        assists: n('assists'),
        totalDamageDealtToChampions: n('totalDamageDealtToChampions'),
        goldEarned: n('goldEarned'),
        totalMinionsKilled: n('totalMinionsKilled'),
        neutralMinionsKilled: n('neutralMinionsKilled'),
        visionScore: opt('visionScore'),
        damageDealtToObjectives: opt('damageDealtToObjectives'),
        timeCCingOthers: opt('timeCCingOthers'),
        teamPosition: positionOf.get(p.participantId) ?? ''
      }
    })
  }
  return {
    name: `${golden.name}-sgp`,
    summary,
    slim: (golden.expected.remappedTimeline ?? null) as SlimTimeline | null
  }
}

/** PARITY_FROM=golden：重新生成已有 sgp 黄金 */
function fromSgpGoldens(dir: string): SgpInput[] {
  return fs
    .readdirSync(dir)
    .filter(f => f.endsWith('.golden.json'))
    .sort()
    .map(f => JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8')))
    .filter(g => g.kind === 'sgp')
    .map(g => ({
      name: g.name as string,
      summary: g.input.summary as SummaryGame,
      slim: g.input.slim
    }))
}

describe('sgp parity golden', () => {
  it('writes one sgp golden per input game', () => {
    expect(process.env.PARITY_OUT, '需设 PARITY_OUT').toBeTruthy()
    const outDir = path.resolve(process.env.PARITY_OUT as string)
    let inputs: SgpInput[]
    if (process.env.PARITY_FROM === 'golden') {
      expect(process.env.PARITY_IN, 'PARITY_FROM=golden 需设 PARITY_IN').toBeTruthy()
      inputs = fromSgpGoldens(path.resolve(process.env.PARITY_IN as string))
    } else if (process.env.PARITY_SGP_FROM_LCU) {
      inputs = [fromLcuGolden(path.resolve(process.env.PARITY_SGP_FROM_LCU))]
    } else {
      expect(
        process.env.PARITY_SGP_RAW,
        '需设 PARITY_SGP_RAW / PARITY_SGP_FROM_LCU / PARITY_FROM=golden 之一'
      ).toBeTruthy()
      const limit = Number(process.env.PARITY_SGP_LIMIT ?? DEFAULT_LIMIT)
      inputs = fromRaw(path.resolve(process.env.PARITY_SGP_RAW as string), limit)
    }
    fs.mkdirSync(outDir, { recursive: true })
    let written = 0
    let withTimeline = 0
    const failed: string[] = []
    for (const input of inputs) {
      try {
        const golden = {
          version: GOLDEN_VERSION,
          kind: 'sgp',
          name: input.name,
          input: { summary: anonymize(input.summary), slim: input.slim },
          expected: sgpExpected(input)
        }
        fs.writeFileSync(path.join(outDir, `${input.name}.golden.json`), JSON.stringify(golden))
        written++
        if (input.slim) withTimeline++
      } catch (err) {
        failed.push(`${input.name}: ${String(err)}`)
      }
    }
    console.log(
      `写出 ${written} 份 SGP 评分黄金（有时间线 ${withTimeline}），失败 ${failed.length}${failed.length ? '：' + failed.join('；') : ''}`
    )
    expect(failed).toEqual([])
    expect(written).toBeGreaterThan(0)
  })
})
