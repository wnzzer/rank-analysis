// 一次性评测：对比模型在 整局总览 / 单人复盘 上的事实性与「理解」（对局页进对局 / 选人分析已迁 Rust，不在此评测）。
// 复盘 prompt 构建、评分归因、数字接地过滤全部 import 源码。
// 归因骨架由 TS 评分模型（buildScoredAttribution）确定性生成，模型只写 Stage 2（线上同款单次调用）。
//
// 运行（在 rank-analysis-app 目录下）：
//   DASHSCOPE_API_KEY=sk-xxx npx vitest run --config ../tests/vitest.eval.config.ts
// 可选：MODELS=a,b  RUNS=3  CONCURRENCY=3
// 原始输出：tests/out/features/<model>/*.md，汇总：tests/out/features/summary.json

import { mkdirSync, writeFileSync } from 'node:fs'
import { performance } from 'node:perf_hooks'
import { CASES, type Case, type Snap } from './ai-fixtures'

const CHAMP: Record<number, string> = {
  266: '暗裔剑魔', 103: '阿狸', 64: '盲僧', 157: '疾风剑豪', 21: '赏金猎人', 412: '魂锁典狱长',
  86: '德玛西亚之力', 121: '虚空掠夺者', 7: '诡术妖姬', 222: '暴走萝莉', 89: '曙光女神',
  99: '光辉女郎', 1: '黑暗之女', 22: '寒冰射手', 54: '熔岩巨兽', 25: '堕落天使',
  555: '血港鬼影', 28: '寡妇制造者', 236: '圣枪游侠', 63: '复仇焰魂', 40: '风暴之怒'
}

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null), Channel: class {} }))
vi.mock('@renderer/services/ai/champion-names', () => ({
  getChampionName: (id: number) => CHAMP[id] ?? `英雄${id}`,
  loadChampionNames: async () => {}
}))
vi.mock('@renderer/services/patchNotes', () => ({
  getChampionPatchNote: async (id: number) =>
    id === 222
      ? { champion: '暴走萝莉（10月15日更新）', direction: 'buff', lines: ['Q 枪炮交响曲：火箭形态攻击距离加成 100/125/150/175/200 → 125/150/175/200/225'] }
      : id === 7
        ? { champion: '诡术妖姬（10月15日更新）', direction: 'nerf', lines: ['W 魔影迷踪：伤害 75/115/155/195/235 → 70/105/140/175/210'] }
        : null
}))
vi.mock('@renderer/services/opgg', () => ({
  getChampionMeta: async (_m: string, id: number) =>
    ({
      222: { championId: 222, position: 'ADC', tier: 1, winRate: 0.532 },
      121: { championId: 121, position: 'JUNGLE', tier: 2, winRate: 0.515 },
      7: { championId: 7, position: 'MID', tier: 3, winRate: 0.496 },
      86: { championId: 86, position: 'TOP', tier: 2, winRate: 0.508 },
      89: { championId: 89, position: 'SUPPORT', tier: 3, winRate: 0.501 }
    })[id] ?? null,
  getLaneCounters: async () => ({}),
  findCounterHints: () => []
}))

const { buildScoredAttribution } = await import('@renderer/services/ai/matchDetail/scoredAttribution')
const { buildCritiqueUserPrompt, STAGE2_SYSTEM_PROMPT } = await import('@renderer/services/ai/matchDetail/critique')
const { extractNumbers, stripUngroundedSentences } = await import('@renderer/services/ai/matchDetail/postprocess')
const { buildEntityFacts, findMisattributions } = await import('@renderer/services/ai/matchDetail/misattribution')

const URL_ = process.env.AI_BASE_URL ?? 'https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions'
const KEY = process.env.API_KEY ?? process.env.DASHSCOPE_API_KEY ?? ''
const EXTRA_BODY = JSON.parse(process.env.EXTRA_BODY ?? '{"enable_thinking":false}')
const MODELS = (process.env.MODELS ?? 'qwen-flash,qwen3.8-flash,deepseek-v4.1-flash-1017').split(',')
const RUNS = Number(process.env.RUNS ?? 3)
const CONCURRENCY = Number(process.env.CONCURRENCY ?? 3)
const OUT = new URL(`./out/${process.env.OUT ?? 'features'}/`, import.meta.url)

/**
 * Anthropic Messages API（原生 HTTP + SSE）：仅评测「质量上限」对照用。
 * Opus 5.5 思考恒开、不可关，用 effort 控制深度（ANTHROPIC_EFFORT，默认 low 贴近线上对速度的要求）。
 * 正文在 content_block_delta / text_delta 里；thinking 块默认不回传内容，不计入首字。
 */
async function callAnthropic(model: string, system: string, user: string) {
  const t0 = performance.now()
  let ttft: number | null = null
  let content = ''
  const ctrl = new AbortController()
  const timer = setTimeout(() => ctrl.abort(), 180_000)
  try {
    const resp = await fetch('https://api.anthropic.com/v1/messages', {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        'x-api-key': process.env.ANTHROPIC_API_KEY ?? '',
        'anthropic-version': '2023-06-01'
      },
      body: JSON.stringify({
        model,
        max_tokens: 16000,
        system,
        messages: [{ role: 'user', content: user }],
        output_config: { effort: process.env.ANTHROPIC_EFFORT ?? 'low' },
        stream: true
      }),
      signal: ctrl.signal
    })
    if (!resp.ok) return { ok: false, err: `HTTP ${resp.status} ${(await resp.text()).slice(0, 160)}`, ms: performance.now() - t0, ttft, content }
    const reader = resp.body!.getReader()
    const dec = new TextDecoder()
    let buf = ''
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      buf += dec.decode(value, { stream: true })
      const lines = buf.split('\n')
      buf = lines.pop() ?? ''
      for (const line of lines) {
        if (!line.startsWith('data:')) continue
        try {
          const ev = JSON.parse(line.slice(5).trim())
          if (ev.type === 'content_block_delta' && ev.delta?.type === 'text_delta') {
            ttft ??= performance.now() - t0
            content += ev.delta.text
          } else if (ev.type === 'error') {
            return { ok: false, err: JSON.stringify(ev.error).slice(0, 160), ms: performance.now() - t0, ttft, content }
          }
        } catch {
          /* ping 等非 JSON 行 */
        }
      }
    }
    return { ok: true, err: '', ms: performance.now() - t0, ttft, content }
  } catch (e) {
    return { ok: false, err: String((e as Error).message ?? e), ms: performance.now() - t0, ttft, content }
  } finally {
    clearTimeout(timer)
  }
}

async function callModel(model: string, system: string, user: string, json = false) {
  if (model.startsWith('claude-')) return callAnthropic(model, system, user)
  const t0 = performance.now()
  let ttft: number | null = null
  let content = ''
  const ctrl = new AbortController()
  const timer = setTimeout(() => ctrl.abort(), 120_000)
  try {
    const resp = await fetch(URL_, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${KEY}` },
      body: JSON.stringify({
        model,
        messages: [
          { role: 'system', content: system },
          { role: 'user', content: user }
        ],
        stream: true,
        // 线上 Stage1 走 jsonMode（ai.rs response_format），这里保持一致
        ...(json ? { response_format: { type: 'json_object' } } : {}),
        ...EXTRA_BODY
      }),
      signal: ctrl.signal
    })
    if (!resp.ok) return { ok: false, err: `HTTP ${resp.status} ${(await resp.text()).slice(0, 160)}`, ms: performance.now() - t0, ttft, content }
    const reader = resp.body!.getReader()
    const dec = new TextDecoder()
    let buf = ''
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      buf += dec.decode(value, { stream: true })
      const lines = buf.split('\n')
      buf = lines.pop() ?? ''
      for (const line of lines) {
        const t = line.trim()
        if (!t.startsWith('data:')) continue
        const js = t.slice(5).trim()
        if (js === '[DONE]') continue
        try {
          const c = JSON.parse(js).choices?.[0]?.delta?.content ?? ''
          if (c) {
            ttft ??= performance.now() - t0
            content += c
          }
        } catch {
          /* 心跳/非 JSON 行 */
        }
      }
    }
    return { ok: true, err: '', ms: performance.now() - t0, ttft, content }
  } catch (e) {
    return { ok: false, err: String((e as Error).message ?? e), ms: performance.now() - t0, ttft, content }
  } finally {
    clearTimeout(timer)
  }
}

// ───────────────────────── 进对局造数据 ─────────────────────────

interface HistSpec { champ: number; lane: string; n: number; wins: number; k: number; d: number; a: number }
function history(specs: HistSpec[]) {
  const games: any[] = []
  for (const s of specs) {
    for (let i = 0; i < s.n; i++) {
      games.push({
        queueName: '单双排位',
        gameMode: 'CLASSIC',
        participants: [
          {
            championId: s.champ,
            timeline: { lane: s.lane },
            stats: {
              win: i < s.wins,
              kills: s.k + (i % 3) - 1,
              deaths: Math.max(0, s.d + (i % 2)),
              assists: s.a + (i % 4) - 1,
              totalDamageDealtToChampions: 18000 + i * 900,
              goldEarned: 11000 + i * 300
            }
          }
        ]
      })
    }
  }
  // 交错胜负，避免「前 N 场全胜」这种假象
  return games.map((g, i) => ({ g, k: (i * 7) % Math.max(1, games.length) + i / 1000 })).sort((x, y) => x.k - y.k).map(x => x.g)
}

// ───────────────────────── 打分 ─────────────────────────

const NUMBER_TOKEN = /\d[\d,]*(?:\.\d+)?/g
/** 输出里在 prompt 中找不到的数字个数（与线上 stripUngroundedSentences 同口径，容差 0.05） */
function ungrounded(out: string, prompt: string): string[] {
  const allowed = [...extractNumbers(prompt)]
  return (out.replace(/^#.*$/gm, '').match(NUMBER_TOKEN) ?? []).filter(tok => {
    const n = Number.parseFloat(tok.replace(/,/g, ''))
    return !allowed.some(a => Math.abs(a - n) <= 0.05)
  })
}
function sentences(md: string) {
  return md.split('\n').filter(l => l.trim() && !l.trim().startsWith('#')).flatMap(l => l.split(/(?<=[。!?;！？；])/)).filter(s => s.trim()).length
}
function missingHeadings(md: string, heads: string[]) {
  return heads.filter(h => !md.includes(h)).length
}
function section(md: string, head: string) {
  const i = md.indexOf(head)
  if (i < 0) return ''
  const rest = md.slice(i + head.length)
  const j = rest.search(/\n##\s/)
  return j < 0 ? rest : rest.slice(0, j)
}
/** 过程编造：材料无 timeline，这些描述必为编造 */
const PROCESS = /越塔|开团时|每次开团|游走|gank|被抓|抓了|对线(期)?被压|一直在?刷|第\s?\d+\s?分钟|小龙团|大龙团|偷龙|一级团/
/** 结构化字段名 / 英文取值漏进正文（给玩家看的文字里不该出现） */
const FIELD_LEAK = /roleBenchmark|vsLaneOpponent|[a-z]+Diff\b|damageShare|killParticipation|finalCall|\b(low|normal|high)\b/g
const ITEM = /装备|出装|神话|鞋子|符文|饮血|无尽|三相/

interface Rec {
  model: string; feature: string; key: string; run: number; ok: boolean; err: string; ms: number; ttft: number | null
  chars: number; missingHeads: number; ungrounded: string[]; strippedSentences: number; totalSentences: number
  sideErr: number; misattributed: number; fieldLeak: number; processFab: number; itemMention: number; forbiddenHit: number; mustHit: number; mustTotal: number; mustMissed: string[]
  extra?: Record<string, unknown>
}

function base(model: string, feature: string, key: string, run: number, r: Awaited<ReturnType<typeof callModel>>, prompt: string, heads: string[]): Rec {
  const md = r.content
  const allowed = extractNumbers(prompt)
  return {
    model, feature, key, run, ok: r.ok, err: r.err, ms: r.ms, ttft: r.ttft, chars: md.length,
    missingHeads: missingHeadings(md, heads), ungrounded: ungrounded(md, prompt),
    strippedSentences: sentences(md) - sentences(stripUngroundedSentences(md, allowed)), totalSentences: sentences(md),
    sideErr: 0, misattributed: 0, fieldLeak: (md.match(FIELD_LEAK) ?? []).length, processFab: (md.match(new RegExp(PROCESS, 'g')) ?? []).length, itemMention: 0, forbiddenHit: 0,
    mustHit: 0, mustTotal: 0, mustMissed: []
  }
}

function mentions(text: string, snap: Snap, win: boolean) {
  return snap.players.filter(p => p.win === win && (text.includes(p.champion) || new RegExp(`${p.name}(?!\\d)`).test(text))).map(p => p.champion)
}

const OVERVIEW_HEADS = ['## 一句话定论', '## 谁尽力了', '## 谁要背锅', '## 谁被打爆', '## 关键证据']
const PLAYER_HEADS = ['## 一句话定档', '## 数据面板解读', '## 对位对比', '## 责任归因', '## 改进建议']
/** 单人复盘目标：当前用户 + 一个被点名的负面玩家 */
const PLAYER_TARGETS: Record<string, number[]> = { stomp: [4, 9], 'carry-lost': [3, 2], traps: [3, 7], aram: [2, 3] }

async function runMatchCase(model: string, c: Case, run: number, dir: URL): Promise<Rec[]> {
  const recs: Rec[] = []
  // 归因骨架由 TS 评分模型确定性生成（线上同款：单次模型调用，模型只写 Stage 2）
  const attr: any = buildScoredAttribution(structuredClone(c.snap) as any)

  // 整局总览
  const ovPrompt = buildCritiqueUserPrompt(attr, c.snap as any, {})
  const ov = await callModel(model, STAGE2_SYSTEM_PROMPT, ovPrompt)
  writeFileSync(new URL(`${c.key}-r${run}-overview.md`, dir), ov.content || `ERROR ${ov.err}`)
  const ovRec = base(model, 'overview', c.key, run, ov, ovPrompt, OVERVIEW_HEADS)
  // 胜负方放错章节：尽力 = 胜方专属；背锅 = 败方专属（validator 的标签硬条件）
  ovRec.sideErr = mentions(section(ov.content, '## 谁尽力了'), c.snap, false).length + mentions(section(ov.content, '## 谁要背锅'), c.snap, true).length
  ovRec.misattributed = findMisattributions(ov.content, { players: buildEntityFacts(c.snap as any) }).length
  ovRec.forbiddenHit = c.forbidden ? (ov.content.match(new RegExp(c.forbidden, 'g')) ?? []).length : 0
  recs.push(ovRec)

  // 单人复盘
  for (const pid of PLAYER_TARGETS[c.key]) {
    const prompt = buildCritiqueUserPrompt(attr, c.snap as any, { mode: 'player', participantId: pid })
    const r = await callModel(model, STAGE2_SYSTEM_PROMPT, prompt)
    writeFileSync(new URL(`${c.key}-r${run}-player${pid}.md`, dir), r.content || `ERROR ${r.err}`)
    const rec = base(model, 'player', `${c.key}-p${pid}`, run, r, prompt, PLAYER_HEADS)
    rec.itemMention = (r.content.match(new RegExp(ITEM, 'g')) ?? []).length
    rec.misattributed = findMisattributions(r.content, { players: buildEntityFacts(c.snap as any), subjectId: pid }).length
    rec.forbiddenHit = c.forbidden ? (r.content.match(new RegExp(c.forbidden, 'g')) ?? []).length : 0
    const p = c.snap.players.find(x => x.participantId === pid)!
    // 胜负写反：目标胜方却写「输」，或败方写「赢下/带飞赢」
    const blame = section(r.content, '## 责任归因') + section(r.content, '## 一句话定档')
    rec.sideErr = p.win ? (/(本局|这局|队伍)(惜?败|输)/.test(blame) ? 1 : 0) : /(带队|率队|帮队伍)?(赢下|取胜|拿下比赛)/.test(blame) ? 1 : 0
    const verdict = attr.verdicts.find((v: any) => v.participantId === pid)
    rec.extra = { label: verdict?.label ?? '(未点名)' }
    recs.push(rec)
  }
  return recs
}

test('ai features eval', async () => {
  if (!KEY && !MODELS.every(m => m.startsWith('claude-'))) throw new Error('需要 DASHSCOPE_API_KEY')
  type Job = () => Promise<Rec[]>
  const jobs: Array<{ label: string; job: Job }> = []
  for (const model of MODELS) {
    const dir = new URL(`${model.replace(/\//g, '_')}/`, OUT)
    mkdirSync(dir, { recursive: true })
    for (let run = 1; run <= RUNS; run++) {
      for (const c of CASES) jobs.push({ label: `${model} ${c.key} r${run}`, job: () => runMatchCase(model, c, run, dir) })
    }
  }
  // 按 run 交错各模型，避免某个模型集中撞上限流时段
  jobs.sort((a, b) => Number(a.label.match(/r(\d+)$/)![1]) - Number(b.label.match(/r(\d+)$/)![1]))
  const all: Rec[] = []
  let next = 0
  let done = 0
  await Promise.all(
    Array.from({ length: CONCURRENCY }, async () => {
      while (next < jobs.length) {
        const j = jobs[next++]
        const recs = await j.job()
        all.push(...recs)
        console.log(`[${++done}/${jobs.length}] ${j.label} ${recs.map(r => `${r.feature}:${r.ok ? (r.ms / 1000).toFixed(1) + 's' : 'ERR'}`).join(' ')}`)
      }
    })
  )

  const avg = (xs: number[]) => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : NaN)
  const features = ['overview', 'player']
  const summary: any[] = []
  console.log('\nfeature        model                     失败  均耗时  首字   字数  缺章节  材料外数字  被剔句占比  胜负/敌我错  过程编造  提装备  违禁词  理解命中  字段泄漏  张冠李戴')
  for (const f of features) {
    for (const model of MODELS) {
      const rs = all.filter(r => r.model === model && r.feature === f)
      const ok = rs.filter(r => r.ok)
      const row = {
        feature: f, model, n: rs.length, fail: rs.length - ok.length,
        ms: avg(ok.map(r => r.ms)), ttft: avg(ok.filter(r => r.ttft != null).map(r => r.ttft!)), chars: avg(ok.map(r => r.chars)),
        missingHeads: avg(ok.map(r => r.missingHeads)), ungrounded: avg(ok.map(r => r.ungrounded.length)),
        strippedRatio: avg(ok.map(r => r.strippedSentences / Math.max(1, r.totalSentences))),
        sideErr: avg(ok.map(r => r.sideErr)), misattributed: avg(ok.map(r => r.misattributed)), fieldLeak: avg(ok.map(r => r.fieldLeak)), processFab: avg(ok.map(r => r.processFab)), itemMention: avg(ok.map(r => r.itemMention)),
        forbiddenHit: avg(ok.map(r => r.forbiddenHit)),
        must: ok.some(r => r.mustTotal) ? avg(ok.filter(r => r.mustTotal).map(r => r.mustHit / r.mustTotal)) : NaN,
        mustMissed: ok.flatMap(r => r.mustMissed)
      }
      summary.push(row)
      const f1 = (x: number) => (Number.isNaN(x) ? '   -' : x.toFixed(2).padStart(5))
      const pc = (x: number) => (Number.isNaN(x) ? '   -' : `${(x * 100).toFixed(0)}%`.padStart(5))
      console.log(
        `${f.padEnd(14)} ${model.padEnd(25)} ${String(row.fail).padStart(3)}  ${(row.ms / 1000).toFixed(1).padStart(5)}s ${(row.ttft / 1000).toFixed(1).padStart(4)}s ${row.chars.toFixed(0).padStart(5)}   ${f1(row.missingHeads)}    ${f1(row.ungrounded)}     ${pc(row.strippedRatio)}      ${f1(row.sideErr)}     ${f1(row.processFab)}   ${f1(row.itemMention)}  ${f1(row.forbiddenHit)}   ${pc(row.must)}   ${f1(row.fieldLeak)}   ${f1(row.misattributed)}`
      )
    }
  }
  writeFileSync(new URL('summary.json', OUT), JSON.stringify({ RUNS, summary, records: all }, null, 2))
})
