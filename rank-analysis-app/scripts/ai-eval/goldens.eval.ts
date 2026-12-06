/**
 * ai-eval 迁 Rust（3b-2）指标 / 汇总 / 盲评随机数对拍 · TS 黄金生成（一次性脚本，随 scripts/ai-eval 删除）。
 *
 * 输出到 AIE_OUT 目录（全部合成数据，可入库）：
 * - metrics.golden.json：固定用例（metrics.spec 全部输入 + 长空白）+ 400 条随机拼接用例的 7 项指标；
 *   labelAgreement / percentile 各 200 例；mulberry32(20261107) 前 64 个值
 * - summary.golden.json：三个场景（有 V0 / 无 V0 / V0 全失败）的结果文件、排序后变体、指标与 summary.md
 * 另输出 blind.golden.json（盲评配对 / 揭盲）。
 * 用法（rank-analysis-app/ 下）：
 *   AIE_OUT=src-tauri/tests/fixtures/ai-eval npx vitest run --config scripts/ai-eval/vitest.eval.config.ts scripts/ai-eval/goldens.eval.ts
 */
import { describe, it, expect } from 'vitest'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import {
  bogusTagCount,
  citationErrors,
  fabricatedNumberRate,
  labelAgreement,
  percentile,
  renderedCitationErrors,
  scoreJargonCount,
  specificity,
  uncitedProcessSentences
} from './metrics'
import { summarizeDir } from './summary'

interface Card {
  id: string
  text: string
}
interface Case {
  output: string
  prompt: string
  cards: Card[]
}
interface Vote {
  participantId: number
  label: string
}
type RowOpts = { legacyStage?: boolean; allFail?: boolean }

/**
 * 与 blind.eval.ts 的 mulberry32 逐字相同（那边未导出；从 .eval.ts 导入会连带跑它的 describe）。
 * @param seed - 种子
 * @returns 返回 [0,1) 随机数的函数
 */
function mulberry32(seed: number) {
  return () => {
    seed |= 0
    seed = (seed + 0x6d2b79f5) | 0
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

/** 随机拼接片段：时间、各种引用写法、伪标签、过程词、评分黑话、数字、特殊空白、句末标点与 markdown 结构 */
const FRAGMENTS: string[] = [
  '14:32',
  '20:10',
  '21:00',
  '9:05',
  '15:00',
  '1:02:03',
  'a14:32',
  '14:32b',
  '第 12 分钟',
  '15 分钟左右',
  '3分钟时',
  '[D2]',
  '[ D2 ]',
  '[d2]',
  '[D9]',
  '[F1]',
  '[ f1 ]',
  '[T1]',
  '[L1]',
  '[S12]',
  '[V4]',
  '[I7]',
  '[F2]',
  '[D3]',
  '[X5]',
  '[TS]',
  '[ ab ]',
  '[abcde]',
  '[链接](x)',
  '[ab](y)',
  '[ D 2 ]',
  '死于',
  '被抓',
  '越塔',
  '蹲草',
  '龙坑',
  '河道',
  '野区',
  '高地',
  '塔下',
  '对线被压',
  '对线压制',
  '拿下小龙',
  '拿大龙',
  '先锋',
  '团战',
  '开团',
  '游走',
  '总分-0.2',
  '总分 +1',
  '（P30~P40）',
  'P50',
  'MP30',
  '对线 -1.9',
  '团战+1.1',
  '发育 −2',
  '标准差',
  'z 值',
  'Z值',
  '分位',
  '分位置',
  '1,209',
  '12.5%',
  '3.14159',
  '0.05',
  '9',
  '25%',
  '50',
  '1e5',
  '００',
  '１２',
  '卡莎',
  '他',
  '团战别当隐身人',
  '参团率太低',
  '补刀差 39',
  '😀',
  '𝟙',
  '\t',
  '  ',
  '　',
  ' ',
  '\r',
  ' ',
  '﻿',
  '。',
  '！',
  '？',
  '；',
  '!',
  '?',
  ';',
  '，',
  '、',
  ':',
  '\n',
  '\n- ',
  '\n* ',
  '\n  - ',
  '\n-',
  '\n## 改进建议\n',
  '\n## 关键时刻\n',
  '\n## 一句话定论\n',
  '\n# 标题\n',
  '\n### 小节\n'
]

/** 卡片池；末尾重复的 D2 覆盖前者（Map 同键后者覆盖） */
const CARD_POOL: Card[] = [
  { id: 'D2', text: '14:32 卡莎 死于小龙坑' },
  { id: 'F1', text: '20:10 大龙坑团战' },
  { id: 'D3', text: '15:00 另一次死亡' },
  { id: 'T1', text: '09:05 第一条小龙 蓝方拿下' },
  { id: 'L1', text: '10:00 对线 经济差 1,209' },
  { id: 'S12', text: '06:00 升到 6 级' },
  { id: 'V4', text: '21:00 视野 12' },
  { id: 'I7', text: '14:32 购买 无尽之刃' },
  { id: 'F2', text: '14:32 下路团战 2 换 3' },
  { id: 'D2', text: '9:05 重复编号的另一张卡' }
]

const PROMPTS = [
  '死亡 9 参团 50 经济 12.5% 补刀 1,209 时长 31:20 14:32',
  '击杀 3 助攻 14 伤害 25,000 视野 0.05 分均 3.14 9:05',
  '',
  '1 2 3 4 5 6 7 8 9 10 12 15 20 21 39 50'
]

const LABELS = ['Carry', '尽力', '犯罪', '被爆', '甩锅']

const SPEC_CARDS: Card[] = [
  { id: 'D2', text: '14:32 卡莎 死于小龙坑' },
  { id: 'F1', text: '20:10 大龙坑团战' }
]

/** 固定用例：metrics.spec 的全部输入 + 长空白 / 长数字 + 重复「改进建议」标题 */
const FIXED: Case[] = [
  { output: '死了 9 次，参团 25%', prompt: '死亡 9 参团 50', cards: [] },
  { output: '[D12] 死了 9 次，参团 25%', prompt: '死亡 9 参团 50', cards: [] },
  { output: '', prompt: 'x', cards: [] },
  {
    output: '- [D2] 14:32 被集火。\n- [D9] 乱引。\n- [F1] 21:00 大龙团。',
    prompt: '',
    cards: SPEC_CARDS
  },
  { output: '- [ D2 ] 14:32 被集火。\n- [d2] 14:32 又被集火。', prompt: '', cards: SPEC_CARDS },
  { output: '[D2] 14:32 被集火，[F1] 14:32 团战。', prompt: '', cards: SPEC_CARDS },
  { output: '[D2] 14:32 被集火，[F1] 20:10 团战。', prompt: '', cards: SPEC_CARDS },
  { output: '14:32 被集火 [D2]，随后 [F1] 20:10 团战。', prompt: '', cards: SPEC_CARDS },
  {
    output: [
      '- 15:00 死了 [D2]。',
      '- 99:00 乱写 [D2]。',
      '- [D9] 乱引。',
      '- [F1] 20:10 团战。'
    ].join('\n'),
    prompt: '',
    cards: [...SPEC_CARDS, { id: 'D3', text: '15:00 另一次死亡' }]
  },
  { output: '[D2] 14:32。', prompt: '', cards: [] },
  { output: '## 关键时刻\n- [ d2 ] a\n## 改进建议\n- 多参团 [ F1 ]', prompt: '', cards: [] },
  { output: 'a [TS] b [ ts ] c [D2] [链接](x) [ab](y)', prompt: '', cards: [] },
  { output: '他 14:32 死于龙坑。[D2] 14:32 死于龙坑。参团 50%。', prompt: '', cards: [] },
  { output: '团战别当隐身人，31.4%参团率太低。几乎每次开团都有他。', prompt: '', cards: [] },
  { output: '他在河道被抓了两次。', prompt: '', cards: [] },
  {
    output: '## 关键时刻\n- [D2] a\n- [D2] b\n## 改进建议\n- 多参团 [F1]\n- 少单带',
    prompt: '',
    cards: []
  },
  {
    output: [
      '## 定论',
      '- 甲：总分-0.2（P30~P40）。对线落后 1209 经济。',
      '- 乙：对线 -1.9，团战+1.1。',
      '- 丙：补刀差 39。'
    ].join('\n'),
    prompt: '对线落后 1209 补刀差 39',
    cards: []
  },
  {
    output: ' '.repeat(3000) + '[ D2 ] 14:32 死于龙坑' + '　'.repeat(3000) + '[TS]。',
    prompt: '14 32',
    cards: SPEC_CARDS
  },
  {
    output: '1'.repeat(2000) + ' '.repeat(2000) + '分钟时被抓。' + '\t'.repeat(2000) + '[ab]',
    prompt: '',
    cards: SPEC_CARDS
  },
  { output: '## 改进建议\n- a [D2]\n## 改进建议\n- b', prompt: '', cards: [] }
]

/**
 * 随机拼接用例。
 * @param n - 条数
 * @returns 用例
 */
function makeCases(n: number): Case[] {
  const rnd = mulberry32(3082)
  const pick = <T>(xs: T[]): T => xs[Math.floor(rnd() * xs.length)]
  const out: Case[] = []
  for (let i = 0; i < n; i++) {
    const len = 1 + Math.floor(rnd() * 40)
    let output = ''
    for (let k = 0; k < len; k++) output += pick(FRAGMENTS) + (rnd() < 0.4 ? ' ' : '')
    const cards = CARD_POOL.filter(() => rnd() < 0.45)
    out.push({ output, prompt: pick(PROMPTS), cards })
  }
  return out
}

/**
 * 一条用例的 7 项指标（TS 现行实现即标准答案）。
 * @param c - 用例
 * @returns 指标
 */
function expectedOf(c: Case) {
  return {
    fabricated: fabricatedNumberRate(c.output, c.prompt),
    citation: citationErrors(c.output, c.cards),
    rendered: renderedCitationErrors(c.output, c.cards),
    uncited: uncitedProcessSentences(c.output),
    specificity: specificity(c.output),
    bogus: bogusTagCount(c.output),
    jargon: scoreJargonCount(c.output)
  }
}

/**
 * 标签一致率用例。
 * @param n - 条数
 * @returns 用例
 */
function makeAgreementCases(n: number) {
  const rnd = mulberry32(4242)
  const votes = (): Vote[] =>
    Array.from({ length: Math.floor(rnd() * 6) }, () => ({
      participantId: 1 + Math.floor(rnd() * 10),
      label: LABELS[Math.floor(rnd() * LABELS.length)]
    }))
  return Array.from({ length: n }, () => {
    const a = votes()
    const b = rnd() < 0.3 ? a.slice() : votes()
    return { a, b, expected: labelAgreement(a, b) }
  })
}

/**
 * 百分位用例。
 * @param n - 条数
 * @returns 用例
 */
function makePercentileCases(n: number) {
  const rnd = mulberry32(9001)
  const ps = [0, 1, 33.3, 50, 90, 99.9, 100]
  return Array.from({ length: n }, () => {
    const xs = Array.from({ length: Math.floor(rnd() * 13) }, () =>
      rnd() < 0.2 ? rnd() * 1000 : Math.floor(rnd() * 30000)
    )
    const p = ps[Math.floor(rnd() * ps.length)]
    return { xs, p, expected: percentile(xs, p) }
  })
}

/**
 * 一个变体的合成结果行（字段同 run.eval.ts；V1pre 带旧两阶段的 stage 字段）。
 * @param variant - 变体名
 * @param rnd - 随机数
 * @param cases - 输出 / 提示词 / 卡片来源
 * @param n - 行数
 * @param opts - legacyStage：失败的整局行一部分标为 Stage 1 失败；allFail：全部失败
 * @returns 结果行
 */
function makeRows(
  variant: string,
  rnd: () => number,
  cases: Case[],
  n: number,
  opts: RowOpts
): Array<Record<string, unknown>> {
  const pick = <T>(xs: T[]): T => xs[Math.floor(rnd() * xs.length)]
  const rows: Array<Record<string, unknown>> = []
  for (let i = 0; i < n; i++) {
    const c = pick(cases)
    const ok = opts.allFail ? false : rnd() < 0.85
    const mode = rnd() < 0.55 ? 'overview' : 'player'
    const stage =
      opts.legacyStage && !ok && mode === 'overview' && rnd() < 0.6 ? 'attribution' : undefined
    const verdicts = Array.from({ length: 1 + Math.floor(rnd() * 4) }, () => ({
      participantId: 1 + Math.floor(rnd() * 10),
      name: `玩家${1 + Math.floor(rnd() * 10)}`,
      label: pick(LABELS)
    }))
    const empty = ok && rnd() < 0.08
    rows.push({
      variant,
      gameId: 1000 + Math.floor(rnd() * 6),
      queueId: pick([420, 450, 2400, 440]),
      run: 1 + Math.floor(rnd() * 2),
      cardIds: c.cards.map(x => x.id),
      mode,
      model: 'm',
      ok,
      ...(ok ? {} : { error: 'HTTP 500' }),
      ...(stage ? { stage } : {}),
      s1Ms: Math.floor(rnd() * 50),
      s1Retried: rnd() < 0.15,
      s2Ms: Math.floor(rnd() * 30000),
      promptChars: c.prompt.length,
      attribution: {
        winReason: pick(['蓝方拿下 [T1] 后滚雪球', '[F2] 团战一波', '无引用的胜因']),
        verdicts
      },
      prompt: c.prompt,
      output: empty ? '' : c.output,
      cards: c.cards
    })
  }
  return rows
}

const SCENARIOS: Array<{ name: string; variants: Array<[string, number, RowOpts]> }> = [
  {
    name: 'with-v0',
    variants: [
      ['V0', 40, {}],
      ['S', 40, {}],
      ['S0', 30, {}],
      ['s1', 20, {}],
      ['S9', 6, { allFail: true }],
      ['V1pre', 30, { legacyStage: true }],
      ['V1b', 25, {}]
    ]
  },
  {
    name: 'no-v0',
    variants: [
      ['S', 30, {}],
      ['S0', 30, {}]
    ]
  },
  {
    name: 'v0-all-fail',
    variants: [
      ['V0', 10, { allFail: true }],
      ['S', 15, {}]
    ]
  }
]

/**
 * 写出一个场景的结果文件并跑 TS 汇总。
 * @param name - 场景名
 * @param variants - [变体, 行数, 选项]
 * @param cases - 用例池
 * @param rnd - 随机数
 * @returns 场景黄金
 */
function buildScenario(
  name: string,
  variants: Array<[string, number, RowOpts]>,
  cases: Case[],
  rnd: () => number
) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), `aie-${name}-`))
  const files: Record<string, string> = {}
  for (const [v, n, opts] of variants) {
    files[v] =
      makeRows(v, rnd, cases, n, opts)
        .map(r => JSON.stringify(r))
        .join('\n') + '\n'
    fs.writeFileSync(path.join(dir, `${v}.jsonl`), files[v])
  }
  const { variants: order, stats, markdown } = summarizeDir(dir)
  fs.rmSync(dir, { recursive: true, force: true })
  return { name, files, variants: order, stats, markdown }
}

/**
 * 由现成的结果文件文本跑 TS 汇总。
 * @param name - 场景名
 * @param files - 变体 → jsonl 全文
 * @returns 场景黄金
 */
function scenarioFromFiles(name: string, files: Record<string, string>) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), `aie-${name}-`))
  for (const [v, text] of Object.entries(files))
    fs.writeFileSync(path.join(dir, `${v}.jsonl`), text)
  const { variants: order, stats, markdown } = summarizeDir(dir)
  fs.rmSync(dir, { recursive: true, force: true })
  return { name, files, variants: order, stats, markdown }
}

/**
 * 门槛恰好相等的一个变体：10 行成功（8 行 6 条合法引用、1 行 1 条、1 行无卡片的 1 条错误引用
 * → 50 条引用 1 个错误 = 0.02）、每篇恰 1 个无引用过程句（= 1.0）、统一耗时、外加 1 行 Stage 1 失败。
 * @param variant - 变体名
 * @param s1Ms - Stage 1 耗时
 * @param s2Ms - Stage 2 耗时
 * @returns jsonl 全文
 */
function gateEqualFile(variant: string, s1Ms: number, s2Ms: number): string {
  const cards: Card[] = [{ id: 'D1', text: '参团不足' }]
  const rows: Array<Record<string, unknown>> = []
  const base = (i: number, ok: boolean) => ({
    variant,
    gameId: 2000 + i,
    queueId: 420,
    run: 1,
    mode: i % 2 ? 'player' : 'overview',
    model: 'm',
    ok,
    attribution: { winReason: '[T1] 滚雪球', verdicts: [] }
  })
  for (let i = 0; i < 10; i++) {
    const cites = i < 8 ? 6 : i === 8 ? 1 : 1
    const body = Array.from(
      { length: cites },
      (_, k) => `[${i === 9 ? 'D2' : 'D1'}] 参团不足${k}。`
    )
    rows.push({
      ...base(i, true),
      mode: 'overview',
      s1Ms,
      s1Retried: false,
      s2Ms,
      promptChars: 10,
      prompt: '参团 50',
      output: `他死于河道。参团50。\n${body.join('\n')}`,
      cards: i === 9 ? [] : cards
    })
  }
  rows.push({ ...base(10, false), mode: 'overview', stage: 'attribution', error: 'HTTP 500' })
  return rows.map(r => JSON.stringify(r)).join('\n') + '\n'
}

/** 改进建议段的随机用例：有引用 / 无引用的 -、* 要点，缩进，后接别的小节 */
function makeAdviceCases(n: number): Case[] {
  const rnd = mulberry32(515)
  const pick = <T>(xs: T[]): T => xs[Math.floor(rnd() * xs.length)]
  const marks = ['- ', '* ', '  - ', '\t* ', '-', '- ']
  const cites = ['[D2]', '[F1]', '[ d3 ]', '[T1]', '[X5]', '']
  const out: Case[] = []
  for (let i = 0; i < n; i++) {
    let output =
      pick(['## 关键时刻\n- [D2] 14:32 死于龙坑。\n', '开场白。\n', '']) + '## 改进建议\n'
    const bullets = 1 + Math.floor(rnd() * 6)
    for (let k = 0; k < bullets; k++) {
      const c = pick(cites)
      output += `${pick(marks)}${rnd() < 0.5 ? c + ' ' : ''}多参团${k}${rnd() < 0.3 ? ' ' + c : ''}。\n`
    }
    if (rnd() < 0.5) output += pick(['## 一句话定论\n- 收尾 [D2]\n', '# 标题\n- 别的小节\n'])
    out.push({ output, prompt: '', cards: CARD_POOL.filter(() => rnd() < 0.5) })
  }
  return out
}

interface BRow {
  gameId: number
  queueId: number
  mode: 'overview' | 'player'
  run: number
  ok: boolean
  output: string
}

/** blind.eval.ts 的分层抽样（逐字） */
const STRATA: Array<[(q: number) => boolean, number]> = [
  [q => q === 420, 6],
  [q => q === 450, 2],
  [q => q === 2400, 2],
  [q => ![420, 450, 2400].includes(q), 2]
]

/**
 * blind.eval.ts 配对逻辑的逐字复制（去掉渲染与 IO；Rust 侧 pairId 为 g<局序号>，这里直接给 gameIndex）。
 * @param a0 - BASE 全部行
 * @param b0 - BEST 全部行
 * @param BASE - 参照变体名
 * @param BEST - 对比变体名
 * @returns 抽中的局与配对
 */
function blindPairsTs(a0: BRow[], b0: BRow[], BASE: string, BEST: string) {
  const a = a0.filter(r => r.ok && r.run === 1)
  const b = b0.filter(r => r.ok && r.run === 1)
  const key = (r: BRow) => `${r.gameId}:${r.mode}`
  const bMap = new Map(b.map(r => [key(r), r]))
  const rnd = mulberry32(20261107)
  const games = [...new Map(a.map(r => [r.gameId, r.queueId])).entries()].sort(
    (x, y) => x[0] - y[0]
  )
  const picked: number[] = []
  for (const [pred, n] of STRATA)
    picked.push(
      ...games
        .filter(([, q]) => pred(q))
        .slice(0, n)
        .map(([id]) => id)
    )
  const pairs: Array<{
    gameIndex: number
    mode: string
    leftIs: string
    left: string
    right: string
  }> = []
  picked.forEach((gameId, gi) => {
    for (const mode of ['overview', 'player'] as const) {
      const ra = a.find(r => r.gameId === gameId && r.mode === mode)
      const rb = bMap.get(`${gameId}:${mode}`)
      if (!ra || !rb) continue
      const flip = rnd() < 0.5
      pairs.push({
        gameIndex: gi + 1,
        mode,
        leftIs: flip ? BEST : BASE,
        left: (flip ? rb : ra).output,
        right: (flip ? ra : rb).output
      })
    }
  })
  return { picked, pairs }
}

/**
 * 合成盲评语料：每局整局 / 单人各一行（+ 第 2 轮行、best 的重复行以覆盖过滤与「后者覆盖」）。
 * @param variant - 变体名
 * @param games - [gameId, queueId] 列表
 * @param skip - 该变体缺失的 `gameId:mode`
 * @returns 结果行
 */
function blindRows(variant: string, games: Array<[number, number]>, skip: string[] = []): BRow[] {
  const rows: BRow[] = []
  for (const [gameId, queueId] of games)
    for (const mode of ['overview', 'player'] as const) {
      if (skip.includes(`${gameId}:${mode}`)) continue
      const mk = (run: number, ok: boolean, tag = ''): BRow => ({
        gameId,
        queueId,
        mode,
        run,
        ok,
        output: `${variant}-${gameId}-${mode}-r${run}-${ok ? 'ok' : 'fail'}${tag}`
      })
      // 先放一条失败的第 1 轮行：必须被 ok 过滤掉
      rows.push(mk(1, false))
      rows.push(mk(1, true))
      rows.push(mk(2, true))
      if (gameId % 5 === 0) rows.push(mk(1, true, '-dup'))
    }
  return rows
}

/** 一批 gameId 递增的局，队列按给定序列 */
const gamesOf = (start: number, queues: number[]): Array<[number, number]> =>
  queues.map((q, i) => [start + i * 3, q])

const FULL_QUEUES = [
  420, 420, 450, 420, 2400, 440, 420, 420, 420, 450, 450, 2400, 2400, 900, 420, 420, 100, 450
]

const BLIND_CASES: Array<{
  name: string
  base: string
  best: string
  baseRows: BRow[]
  bestRows: BRow[]
}> = [
  {
    name: 'small',
    base: 'V0',
    best: 'S',
    baseRows: blindRows('V0', gamesOf(101, [420, 450, 2400, 440])),
    bestRows: blindRows('S', gamesOf(101, [420, 450, 2400, 440]), ['104:player'])
  },
  {
    name: 'full-corpus-caps',
    base: 'V1pre',
    best: 'S',
    baseRows: blindRows('V1pre', gamesOf(200, FULL_QUEUES)),
    bestRows: blindRows('S', gamesOf(200, FULL_QUEUES))
  },
  { name: 'empty-corpus', base: 'V0', best: 'S', baseRows: [], bestRows: [] },
  {
    name: 'no-overlap',
    base: 'V0',
    best: 'S',
    baseRows: blindRows('V0', gamesOf(500, [420, 420])),
    bestRows: blindRows('S', gamesOf(900, [420, 420]))
  }
]

interface UKey {
  base?: string
  best: string
  pairs: Array<{ pairId: string; leftIs: string }>
}
interface UVote {
  pairId: string
  choice: string | null
  useful: string
  wrong: string
}

/**
 * unblind.eval.ts 揭盲逻辑的逐字复制（去掉 IO）。
 * @param key - blind-key
 * @param votes - 投票
 * @returns 胜率、已投、跳过、是否达标与输出行
 */
function unblindTs(key: UKey, votes: UVote[]) {
  const base = key.base ?? 'V0'
  const leftIs = new Map(key.pairs.map(p => [p.pairId, p.leftIs]))
  let score = 0
  let voted = 0
  let unknown = 0
  const byMode: Record<string, { score: number; n: number }> = {}
  for (const v of votes) {
    if (!v.choice) continue
    if (!leftIs.has(v.pairId)) {
      unknown++
      continue
    }
    voted++
    const winner =
      v.choice === 'T'
        ? null
        : v.choice === 'L'
          ? leftIs.get(v.pairId)
          : leftIs.get(v.pairId) === base
            ? key.best
            : base
    const s = v.choice === 'T' ? 0.5 : winner === key.best ? 1 : 0
    score += s
    const mode = v.pairId.split('-')[1]
    byMode[mode] = { score: (byMode[mode]?.score ?? 0) + s, n: (byMode[mode]?.n ?? 0) + 1 }
  }
  const rate = voted ? score / voted : 0
  const lines = [
    `${key.best} 对 ${base} 盲评胜率：${(rate * 100).toFixed(1)}%（${voted} 对已投）→ ${rate >= 0.65 ? '✅ 达标' : '❌ 未达标'}`,
    ...(unknown ? [`（跳过 ${unknown} 票：pairId 不在 blind-key.json）`] : []),
    ...Object.entries(byMode).map(
      ([m, x]) => `- ${m}: ${((x.score / x.n) * 100).toFixed(1)}%（${x.n} 对）`
    ),
    '',
    '标注"写错的一句"：',
    ...votes.filter(v => v.wrong).map(v => `- ${v.pairId}: ${v.wrong}`)
  ]
  return { rate, voted, unknown, passed: rate >= 0.65, lines }
}

/**
 * 揭盲用例：n 对的 key，前 wins 票 best 胜、随后 ties 票平、其余 best 输。
 * @param name - 用例名
 * @param n - 对数
 * @param wins - best 胜数
 * @param ties - 平票数
 * @param base - key.base（undefined 为旧 key）
 * @returns 用例
 */
function unblindCase(name: string, n: number, wins: number, ties: number, base?: string) {
  const b = base ?? 'V0'
  const pairs = Array.from({ length: n }, (_, i) => ({
    pairId: `g${Math.floor(i / 2) + 1}-${i % 2 ? 'player' : 'overview'}`,
    leftIs: i % 3 === 0 ? 'S' : b
  }))
  const key: UKey = { ...(base ? { base } : {}), best: 'S', pairs }
  const votes: UVote[] = pairs.map((p, i) => {
    const bestLeft = p.leftIs === 'S'
    const choice = i < wins ? (bestLeft ? 'L' : 'R') : i < wins + ties ? 'T' : bestLeft ? 'R' : 'L'
    return { pairId: p.pairId, choice, useful: '', wrong: i % 7 === 0 ? `错句${i}` : '' }
  })
  return { name, key, votes, expected: unblindTs(key, votes) }
}

/** 揭盲用例集：65% 边界、64.5%、零票、X / 空串 / 未知 pairId / null */
function unblindCases() {
  const weird = unblindCase('weird-choices', 6, 3, 1)
  weird.votes[4].choice = 'X'
  weird.votes[5].choice = ''
  weird.votes.push({ pairId: 'g99-overview', choice: 'L', useful: '', wrong: '' })
  weird.votes.push({ pairId: 'g1-overview', choice: null, useful: '', wrong: '' })
  weird.expected = unblindTs(weird.key, weird.votes)
  return [
    unblindCase('exactly-65-13of20', 20, 13, 0),
    unblindCase('65-via-ties', 20, 12, 2),
    unblindCase('60-12of20', 20, 12, 0),
    unblindCase('64.5-129of200', 200, 129, 0),
    unblindCase('all-win-old-key', 10, 10, 0),
    unblindCase('base-s0', 8, 5, 1, 'S0'),
    unblindCase('zero-votes', 0, 0, 0),
    weird
  ]
}

describe('ai-eval goldens', () => {
  it('writes metrics / summary goldens', () => {
    const out = process.env.AIE_OUT ?? ''
    if (!out) throw new Error('需设 AIE_OUT（输出目录）')
    const cases = [...FIXED, ...makeCases(400)]
    const seq = mulberry32(20261107)
    const metrics = {
      version: 1,
      kind: 'ai-eval-metrics',
      cases: [...cases, ...makeAdviceCases(20)].map(c => ({ ...c, expected: expectedOf(c) })),
      labelAgreement: makeAgreementCases(200),
      percentile: makePercentileCases(200),
      mulberry32: { seed: 20261107, values: Array.from({ length: 64 }, () => seq()) }
    }
    const rnd = mulberry32(777)
    const summary = {
      version: 1,
      kind: 'ai-eval-summary',
      scenarios: SCENARIOS.map(s => buildScenario(s.name, s.variants, cases, rnd))
    }
    // 追加场景（在随机场景之后，不改变既有黄金）
    const gateEq = scenarioFromFiles('gate-equality', {
      V0: gateEqualFile('V0', 400, 600),
      S: gateEqualFile('S', 500, 1000)
    })
    const sStats = gateEq.stats.S
    expect(sStats.renderedCitationErrorRate).toBe(0.02)
    expect(sStats.uncitedProcessPerDoc).toBe(1)
    expect(sStats.p50Ms).toBe(gateEq.stats.V0.p50Ms * 1.5)
    expect(sStats.fabricatedRate).toBe(gateEq.stats.V0.fabricatedRate)
    expect(gateEq.markdown).not.toContain('❌')
    expect(gateEq.markdown).not.toContain('n/a')
    expect(gateEq.markdown.match(/✅/g)?.length).toBe(6)
    const v0Only = buildScenario('v0-only', [['V0', 12, {}]], cases, rnd)
    expect(v0Only.markdown).toContain('## 门槛\n\n\n')
    const emptyVariant = scenarioFromFiles('v0-and-empty-variant', {
      V0: buildScenario('tmp', [['V0', 15, {}]], cases, rnd).files.V0,
      S: ''
    })
    summary.scenarios.push(gateEq, v0Only, emptyVariant)
    expect(summary.scenarios[0].variants).toEqual(['V0', 'S', 'S0', 's1', 'S9', 'V1b', 'V1pre'])
    expect(summary.scenarios[0].markdown).toContain('### S\n')
    expect(summary.scenarios[0].markdown).toContain('⚠️ n/a（无成功样本）')
    expect(summary.scenarios[1].markdown).toContain('⚠️ V0 无成功样本')
    expect(summary.scenarios[2].markdown).toContain('⚠️ V0 无成功样本')
    fs.mkdirSync(path.resolve(out), { recursive: true })
    fs.writeFileSync(path.join(out, 'metrics.golden.json'), JSON.stringify(metrics))
    fs.writeFileSync(path.join(out, 'summary.golden.json'), JSON.stringify(summary))
    const blind = {
      version: 1,
      kind: 'ai-eval-blind',
      pairing: BLIND_CASES.map(c => ({
        name: c.name,
        base: c.base,
        best: c.best,
        baseRows: c.baseRows,
        bestRows: c.bestRows,
        expected: blindPairsTs(c.baseRows, c.bestRows, c.base, c.best)
      })),
      unblind: unblindCases()
    }
    const full = blind.pairing.find(c => c.name === 'full-corpus-caps')!.expected
    expect(full.picked.length).toBe(12)
    expect(full.pairs.length).toBe(24)
    expect(full.pairs.some(p => p.leftIs === 'S')).toBe(true)
    expect(full.pairs.some(p => p.leftIs === 'V1pre')).toBe(true)
    expect(blind.pairing.find(c => c.name === 'empty-corpus')!.expected.pairs.length).toBe(0)
    expect(blind.unblind[0].expected.passed).toBe(true)
    expect(blind.unblind[3].expected.passed).toBe(false)
    expect(blind.unblind[6].expected.rate).toBe(0)
    fs.writeFileSync(path.join(out, 'blind.golden.json'), JSON.stringify(blind))
    console.log(
      `metrics 用例 ${metrics.cases.length}，labelAgreement ${metrics.labelAgreement.length}，` +
        `percentile ${metrics.percentile.length}；summary 场景 ${summary.scenarios.length}`
    )
  })
})
