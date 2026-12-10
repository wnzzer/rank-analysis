/**
 * AI 复盘迁 Rust（3b-1）对拍 · TS 黄金生成（临时脚本，子项目 2 删除）。
 *
 * AIR_KIND=prompt（默认）：PARITY_IN 下每局 { game, slim }（+ champions.json）→ AIR_OUT/<名>.golden.json
 *   { version: 1, kind: 'ai-review-prompt', name, input: { game, slim, championNames, profiles }, expected: { attribution, entities, cases } }
 *   - cases：整局 1 份 + 每名玩家 1 份单人复盘（visibleCardIds / system / user / allowedNumbers）
 *   - P1-F1 垫片恒开（queueId 400 按 420 分类，同 Rust classify_mode）
 *   - P1-F4：快照显示名与 Rust 规则不一致的局判失败
 *   - profiles：按身份序号确定性合成（null / 空战绩 / 各分支 / 备注），覆盖近期画像文本的每个分支
 *   PARITY_FROM=golden：改读 PARITY_IN 下 kind=lcu 的 *.golden.json 的 input；AIR_ONLY=a,b 只取这些名字
 *   PARITY_NULL_SLIM=1：slim 置 null，名字加 -notl
 *   AIR_SYNTHETIC=1：额外写 synthetic-ranked-notl / synthetic-aram-notl（noTimelineBaseline 的 makeGame）
 * AIR_KIND=postprocess：回归局 A 的四种清洗上下文 × 合成模型输出 → AIR_OUT/postprocess.golden.json（含逐块前缀）
 *
 * 用法（rank-analysis-app/ 下）：
 *   AIR_KIND=prompt PARITY_IN=<目录> AIR_OUT=<目录> npx vitest run --config scripts/parity/vitest.parity.config.ts scripts/parity/aiReviewGolden.eval.ts
 */
import { describe, it, expect, vi } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'

vi.mock('@tauri-apps/api/core', async () => {
  const nodeFs = await import('node:fs')
  const nodePath = await import('node:path')
  const file = process.env.PARITY_IN
    ? nodePath.resolve(process.env.PARITY_IN, 'champions.json')
    : ''
  const list =
    file && nodeFs.existsSync(file)
      ? JSON.parse(nodeFs.readFileSync(file, 'utf8'))
      : Array.from({ length: 999 }, (_, i) => ({ value: i + 1, label: `测试英雄${i + 1}` }))
  return { invoke: async (cmd: string) => (cmd === 'get_champion_options' ? list : null) }
})

// P1-F1 垫片恒开：Rust 把 400 并入排位类
vi.mock('@renderer/services/ai/shared/modeContext', async importOriginal => {
  const actual = await importOriginal<typeof import('@renderer/services/ai/shared/modeContext')>()
  return {
    ...actual,
    classifyMode: (queueId: number, gameMode: string) =>
      queueId === 400 && gameMode !== 'CHERRY'
        ? actual.classifyMode(420, gameMode)
        : actual.classifyMode(queueId, gameMode)
  }
})

import { getChampionName, loadChampionNames } from '@renderer/services/ai/champion-names'
import { buildMatchSnapshot, type MatchSnapshot } from '@renderer/services/ai/shared/snapshot'
import { buildPuuidMap, remapTimeline } from '@renderer/services/ai/shared/timeline/remap'
import {
  visibleCards,
  type SlimTimeline,
  type TimelineCard
} from '@renderer/services/ai/shared/timeline'
import { buildRecentProfile, type RecentGameRaw } from '@renderer/services/ai/shared/recentProfile'
import type { RecentPlayerProfile } from '@renderer/services/ai/shared/types'
import { buildScoredAttribution } from '@renderer/services/ai/matchDetail/scoredAttribution'
import {
  buildCritiqueUserPrompt,
  STAGE2_SYSTEM_PROMPT
} from '@renderer/services/ai/matchDetail/critique'
import {
  cleanReportMarkdown,
  extractNumbers,
  type CleanOptions
} from '@renderer/services/ai/matchDetail/postprocess'
import { buildEntityFacts } from '@renderer/services/ai/matchDetail/misattribution'
import type { Game } from '@renderer/types/domain/match'

const VERSION = 1
const REGRESSION_A = path.resolve(
  'src/services/ai/shared/scoring/__tests__/fixtures/regression-a.json'
)
/** composable 在时间线不可用时拼在点评前的提示（前端拼接，清洗必须对它恒等） */
const NOTICE = '> 本局时间线不可用，已按终局数据复盘\n\n'

const write = (dir: string, name: string, obj: unknown): void => {
  fs.mkdirSync(dir, { recursive: true })
  fs.writeFileSync(path.join(dir, `${name}.golden.json`), JSON.stringify(obj))
}

// ── 身份与名字（同 golden.eval.ts）──

function participantsOf(game: Game): Game['participants'] {
  return game.gameDetail?.participants?.length ? game.gameDetail.participants : game.participants
}

function identitiesOf(game: Game): Game['participantIdentities'] {
  return game.gameDetail?.participantIdentities?.length
    ? game.gameDetail.participantIdentities
    : game.participantIdentities
}

function championNames(game: Game): Record<string, string> {
  const out: Record<string, string> = {}
  for (const { championId: id } of participantsOf(game)) {
    const name = getChampionName(id)
    if (name !== `英雄${id}`) out[String(id)] = name
  }
  return out
}

type IdentityPlayer = {
  gameName?: string | null
  tagLine?: string | null
  summonerName?: string | null
  puuid?: string
}

/** Rust input.rs#player_display_name 的 TS 镜像（P1-F4） */
function f4Name(player: IdentityPlayer | undefined): string {
  const present = (v: string | null | undefined) =>
    typeof v === 'string' && v !== '' ? v : undefined
  const gameName = present(player?.gameName)
  const tagLine = present(player?.tagLine)
  if (gameName && tagLine) return `${gameName}#${tagLine}`
  if (gameName) return gameName
  return present(player?.summonerName) ?? '未知玩家'
}

function assertF4(game: Game, snap: MatchSnapshot): void {
  const ids = identitiesOf(game)
  participantsOf(game).forEach((p, index) => {
    const identity = ids[p.participantId - 1] ?? ids[index]
    const name = identity ? f4Name(identity.player as IdentityPlayer) : `玩家${p.participantId}`
    const got = snap.players.find(x => x.participantId === p.participantId)?.name
    if (got !== name) throw new Error(`P1-F4：参与者 ${p.participantId} 的显示名与 Rust 规则不一致`)
  })
}

// ── 合成画像 ──

const raw = (pos: string, champ: number, win: boolean, k = 5, d = 3, a = 7): RecentGameRaw => ({
  teamPosition: pos,
  championId: champ,
  win,
  kills: k,
  deaths: d,
  assists: a
})
const rep = <T>(n: number, x: T): T[] => Array.from({ length: n }, () => x)

const PROFILE_VARIANTS: Array<() => RecentPlayerProfile | null> = [
  () => null,
  () =>
    buildRecentProfile({ currentTeamPosition: 'MIDDLE', currentChampionId: 1, recentGames: [] }),
  () => ({
    ...buildRecentProfile({
      currentTeamPosition: 'TOP',
      currentChampionId: 86,
      recentGames: [...rep(18, raw('JUNGLE', 64, true)), ...rep(2, raw('TOP', 86, false))]
    }),
    note: '[拉黑] 演员'
  }),
  () =>
    buildRecentProfile({
      currentTeamPosition: 'TOP',
      currentChampionId: 9999,
      recentGames: [...rep(6, raw('TOP', 86, false, 1, 0, 2)), ...rep(14, raw('JUNGLE', 64, true))]
    }),
  () =>
    buildRecentProfile({
      currentTeamPosition: 'JUNGLE',
      currentChampionId: 64,
      recentGames: [...rep(12, raw('JUNGLE', 64, true, 7, 2, 9)), ...rep(8, raw('', 1, false))]
    }),
  () => ({
    ...buildRecentProfile({
      currentTeamPosition: 'BOTTOM',
      currentChampionId: 22,
      recentGames: [
        raw('BOTTOM', 22, true, 3, 7, 1),
        raw('UTILITY', 412, false),
        raw('BOTTOM', 22, true)
      ]
    }),
    note: '[友好]'
  })
]

function syntheticProfiles(game: Game): Record<string, RecentPlayerProfile | null> {
  const out: Record<string, RecentPlayerProfile | null> = {}
  identitiesOf(game).forEach((idn, i) => {
    const puuid = (idn?.player as IdentityPlayer | undefined)?.puuid
    if (puuid) out[puuid] = PROFILE_VARIANTS[i % PROFILE_VARIANTS.length]()
  })
  return out
}

// ── 提示词黄金 ──

function promptGolden(name: string, game: Game, slim: SlimTimeline | null): unknown {
  const remapped = slim ? remapTimeline(slim, buildPuuidMap(game)) : null
  const profiles = syntheticProfiles(game)
  const snap = buildMatchSnapshot(game, new Map(Object.entries(profiles)), remapped)
  assertF4(game, snap)
  const att = buildScoredAttribution(snap)
  const cards = snap.timeline?.cards
  const caseOf = (mode: 'overview' | 'player', pid?: number) => {
    const user = buildCritiqueUserPrompt(
      att,
      snap,
      mode === 'player' ? { mode, participantId: pid } : {}
    )
    return {
      mode,
      participantId: pid ?? null,
      visibleCardIds: cards ? visibleCards(cards, mode, pid, att.winReason).map(c => c.id) : null,
      system: STAGE2_SYSTEM_PROMPT,
      user,
      allowedNumbers: [...extractNumbers(user)]
    }
  }
  const cases = [caseOf('overview'), ...snap.players.map(p => caseOf('player', p.participantId))]
  return {
    version: VERSION,
    kind: 'ai-review-prompt',
    name,
    input: { game, slim, championNames: championNames(game), profiles },
    expected: JSON.parse(
      JSON.stringify({ attribution: att, entities: buildEntityFacts(snap), cases })
    )
  }
}

/** noTimelineBaseline.spec.ts 的 makeGame */
function makeGame(queueId: number, gameMode: string, mapId: number, noPositions: boolean): Game {
  const POS = ['TOP', 'JUNGLE', 'MIDDLE', 'BOTTOM', 'UTILITY']
  const ids = Array.from({ length: 10 }, (_, i) => i + 1)
  return {
    gameId: 4242,
    queueName: '测试队列',
    gameDuration: 1830,
    queueId,
    gameMode,
    mapId,
    participants: ids.map(id => {
      const pos = POS[(id - 1) % 5]
      return {
        participantId: id,
        teamId: id <= 5 ? 100 : 200,
        championId: id,
        spell1Id: 4,
        spell2Id: id % 2 ? 11 : 7,
        teamPosition: noPositions ? '' : pos,
        stats: {
          win: id <= 5,
          kills: (id * 3) % 11,
          deaths: (id * 5) % 9,
          assists: (id * 7) % 13,
          totalDamageDealtToChampions: 9000 + id * 1700,
          totalDamageTaken: 12000 + id * 900,
          goldEarned: 8000 + id * 600,
          totalMinionsKilled: pos === 'JUNGLE' || pos === 'UTILITY' ? 30 : 140 + id * 5,
          neutralMinionsKilled: pos === 'JUNGLE' ? 120 : 4,
          totalHeal: 500 + id * 100,
          damageDealtToTurrets: id * 400,
          perk0: 8005,
          perkSubStyle: 8200,
          item6: 3340,
          doubleKills: id % 3 === 0 ? 1 : 0,
          visionScore: 10 + id * 2,
          visionWardsBoughtInGame: id % 4
        },
        timeline: { lane: noPositions ? 'NONE' : pos, role: 'NONE' }
      }
    }),
    participantIdentities: ids.map(id => ({
      participantId: id,
      player: { gameName: `玩家${id}`, tagLine: '0000', puuid: `puuid-${id}` }
    }))
  } as unknown as Game
}

function readInputs(): Array<{ name: string; game: Game; slim: SlimTimeline | null }> {
  const inDir = path.resolve(process.env.PARITY_IN as string)
  const fromGolden = process.env.PARITY_FROM === 'golden'
  const only = process.env.AIR_ONLY ? new Set(process.env.AIR_ONLY.split(',')) : null
  const nullSlim = process.env.PARITY_NULL_SLIM === '1'
  const out: Array<{ name: string; game: Game; slim: SlimTimeline | null }> = []
  for (const file of fs.readdirSync(inDir).sort()) {
    const isGolden = file.endsWith('.golden.json')
    if (fromGolden ? !isGolden : !file.endsWith('.json') || isGolden || file === 'champions.json')
      continue
    const base = file.replace(fromGolden ? /\.golden\.json$/ : /\.json$/, '')
    if (only && !only.has(base)) continue
    const parsed = JSON.parse(fs.readFileSync(path.join(inDir, file), 'utf8'))
    if (fromGolden && parsed.kind !== 'lcu') continue
    const src = fromGolden ? parsed.input : parsed
    out.push({
      name: base + (nullSlim ? '-notl' : ''),
      game: src.game,
      slim: nullSlim ? null : (src.slim ?? null)
    })
  }
  return out
}

// ── 后处理黄金 ──

type Ctx = {
  verdicts: Array<{ name: string; label: string }>
  allowedNumbers: number[]
  cards: TimelineCard[]
  entities: ReturnType<typeof entities> | null
}
const entities = (snap: MatchSnapshot, subjectId?: number) =>
  subjectId === undefined
    ? { players: buildEntityFacts(snap) }
    : { players: buildEntityFacts(snap), subjectId }

const optsOf = (c: Ctx): CleanOptions => ({
  verdicts: c.verdicts.length ? c.verdicts : undefined,
  allowedNumbers: new Set(c.allowedNumbers),
  cards: c.cards.length ? c.cards : undefined,
  entityFacts: c.entities ?? undefined
})

/** 按码点切的前缀长度：每 step 个码点一刀 */
const stepCuts = (md: string, step: number): number[] => {
  const n = Array.from(md).length
  const cuts: number[] = []
  for (let i = step; i < n; i += step) cuts.push(i)
  return [...cuts, n]
}
/** 每个换行之后一刀（前缀含换行） */
const lineCuts = (md: string): number[] => {
  const chars = Array.from(md)
  const cuts = chars.flatMap((ch, i) => (ch === '\n' ? [i + 1] : []))
  return [...cuts, chars.length]
}

function postprocessGolden(): unknown {
  const fixture = JSON.parse(fs.readFileSync(REGRESSION_A, 'utf8')) as {
    game: Game
    slim: SlimTimeline
  }
  const remapped = remapTimeline(fixture.slim, buildPuuidMap(fixture.game))
  const snap = buildMatchSnapshot(fixture.game, undefined, remapped)
  const att = buildScoredAttribution(snap)
  const noTl = buildMatchSnapshot(fixture.game, undefined, null)
  const attNoTl = buildScoredAttribution(noTl)
  const cards = snap.timeline!.cards
  const me = snap.players.find(p => p.isMe) ?? snap.players[0]
  const pid = me.participantId
  const roster = (a: typeof att) => a.verdicts.map(v => ({ name: v.name, label: v.label }))
  const contexts: Record<string, Ctx> = {
    overview: {
      verdicts: roster(att),
      allowedNumbers: [...extractNumbers(buildCritiqueUserPrompt(att, snap))],
      cards: visibleCards(cards, 'overview', undefined, att.winReason),
      entities: entities(snap)
    },
    player: {
      verdicts: [],
      allowedNumbers: [
        ...extractNumbers(
          buildCritiqueUserPrompt(att, snap, { mode: 'player', participantId: pid })
        )
      ],
      cards: visibleCards(cards, 'player', pid, att.winReason),
      entities: entities(snap, pid)
    },
    overviewNoTimeline: {
      verdicts: roster(attNoTl),
      allowedNumbers: [...extractNumbers(buildCritiqueUserPrompt(attNoTl, noTl))],
      cards: [],
      entities: entities(noTl)
    },
    none: { verdicts: [], allowedNumbers: [], cards: [], entities: null }
  }

  const P = snap.players
  const byId = (id: number) => P.find(p => p.participantId === id)!
  const v0 = att.verdicts[0]
  const a = byId(v0.participantId)
  const b = P.find(p => p.teamId !== a.teamId && p.gold !== a.gold)!
  const other = P.find(p => p.participantId !== pid && p.kills !== me.kills)!
  const teamA = snap.teams.find(t => t.teamId === a.teamId)!
  const teamB = snap.teams.find(t => t.teamId !== a.teamId)!
  const crime =
    att.verdicts.find(v => v.label === '犯罪' || v.label === '缚地灵') ?? att.verdicts[1]
  const effort = att.verdicts.find(v => v.label === '尽力' || v.label === 'Carry') ?? v0
  const ov = contexts.overview.cards
  const death = ov.find(c => c.kind === 'death') ?? cards.find(c => c.kind === 'death')!
  const timeOf = (c: TimelineCard) => c.text.match(/\b\d{1,2}:\d{2}\b/)?.[0] ?? '0:00'
  const otherDeath =
    cards.find(c => c.kind === 'death' && c.id !== death.id && !c.text.includes(timeOf(death))) ??
    death
  const side = snap.players.find(p => p.win)?.teamId === 100 ? '蓝方' : '红方'

  const rawCases: Array<[string, string, string]> = [
    [
      'fabricated-overview',
      'overview',
      `## 一句话定论\n${side}赢下这局，${v0.name} 打出 98765 伤害。\n\n## 谁尽力了\n- ${effort.name}：参团率 ${byId(effort.participantId).killParticipation}%，扛起全队。凭空 12345 金币。`
    ],
    [
      'misattribution',
      'overview',
      `## 关键证据\n- ${a.champion}：只有 ${b.gold} 金币。参团率 ${a.killParticipation}%。\n- ${b.champion} 经济 ${b.gold}。`
    ],
    [
      'citation-out-of-range',
      'overview',
      `## 关键证据\n- [${ov[0].id}] ${ov[0].text}。\n- 这张卡不存在 [D99]。别的事 [Z1]。`
    ],
    [
      'citation-misplaced',
      'overview',
      `## 关键证据\n- ${timeOf(death)} 有人倒下 [${otherDeath.id}]。\n- ${timeOf(death)} 又一次 [ ${death.id.toLowerCase()} ] 。`
    ],
    [
      'bogus-tags',
      'overview',
      `## 关键证据\n[TS] 行首标记\n- 先看 [TS] 再看 [ ab ] 和 [链接](http://a.b)。`
    ],
    [
      'duplicate-person',
      'overview',
      `## 谁要背锅\n- ${crime.name}：工具人 — ${byId(crime.participantId).deaths}次死亡\n\n## 谁被打爆 / 被连累\n- ${crime.name}（被爆）：又一次 — ${byId(crime.participantId).gold}金币`
    ],
    [
      'wrong-section',
      'overview',
      `## 谁尽力了\n- ${crime.name}：开团机器\n- 路人#99999：送人头\n## 谁要背锅\n- 本局没人能甩锅，混战自有命数\n## 谁被打爆 / 被连累\n- 某位路人：认不出\n## 关键证据\n- 路人#99999 死亡 14`
    ],
    [
      'score-jargon',
      'overview',
      `## 一句话定论\n- ${v0.name}：总分 -0.2（P30~P40）。对线 -1.9 被压。参团率 ${a.killParticipation}%。\n- Z 值偏低。z值 0.3。处于第 30 分位。分位置没问题。`
    ],
    [
      'half-stream',
      'overview',
      `## 谁尽力了\n- ${v0.name}：参团率 ${a.killParticipation}%，又打出 3\n- 见 [${death.id.slice(0, 1)}`
    ],
    [
      'player-fabricated',
      'player',
      `## 一句话定档\n你这局 ${me.kills} 杀 ${me.deaths} 死。\n\n## 责任归因\n你没拖后腿。数字上是负资产——77次死亡、参团率 13%。你有 ${other.kills} 次击杀。`
    ],
    [
      'none-context',
      'none',
      `## 一句话判断\n- 对面中单：总分 -0.2。稳。\n## 优势点\n- 甲#1234：好\n## 风险点\n- 甲#1234：差`
    ],
    [
      'comparison',
      'overview',
      `## 关键证据\n- ${a.champion}：KDA ${a.kda} 对比${b.champion} ${b.kda}。\n- 胜方打野 ${a.kills} 杀。`
    ],
    [
      'k-notation',
      'overview',
      `## 关键证据\n- ${a.champion}：经济 ${(b.gold / 1000).toFixed(1)}k。\n- ${a.champion}：经济 ${(a.gold / 10000).toFixed(2)}万。`
    ],
    [
      'whitespace',
      'overview',
      `## 关键证据\r\n- ${a.champion}：只有 ${b.gold} 金币。\r\n-\u3000${a.champion}：\uFEFF参团率 ${a.killParticipation}%\u2028[TS] 后面。`
    ],
    [
      'astral',
      'overview',
      `## 谁尽力了\n- ${'😀'.repeat(21)}：总分 -0.2。好。\n- 😀玩家#12345：上榜`
    ],
    [
      'thousands',
      'player',
      `## 数据面板解读\n- 经济 ${me.gold.toLocaleString('en-US')}，伤害 ${me.damage.toLocaleString('en-US')}。\n- 被压 1,234,567 经济。`
    ],
    ['empty', 'overview', ''],
    ['headings-only', 'overview', '## 一句话定论\n\n## 谁尽力了\n'],
    [
      'no-timeline-context',
      'overviewNoTimeline',
      `## 关键证据\n- [D1] 引用保持原样。${a.champion} ${a.kills} 杀。`
    ],
    [
      'team-totals',
      'overview',
      `## 关键证据\n- ${a.champion}：队伍 ${teamA.totalKills} 杀碾压。全队 ${teamB.totalKills} 次击杀。\n- ${a.champion}：全队 ${teamA.totalKills + 7} 次击杀里他只沾了零头。`
    ]
  ]

  const cases = rawCases.map(([id, context, markdown]) => {
    const opts = optsOf(contexts[context])
    const clean = (s: string) => cleanReportMarkdown(s, opts)
    if (markdown && clean(NOTICE + markdown) !== NOTICE + clean(markdown)) {
      throw new Error(`时间线提示前缀在 ${id} 上不是清洗恒等的`)
    }
    const prefixes = (cuts: number[]) =>
      cuts.map(len => ({ len, expected: clean(Array.from(markdown).slice(0, len).join('')) }))
    const chunks = [
      { scheme: 'step9', prefixes: prefixes(stepCuts(markdown, 9)) },
      { scheme: 'lines', prefixes: prefixes(lineCuts(markdown)) },
      ...(id === 'half-stream'
        ? [{ scheme: 'step1', prefixes: prefixes(stepCuts(markdown, 1)) }]
        : [])
    ]
    return { id, context, markdown, expected: clean(markdown), chunks }
  })
  return {
    version: VERSION,
    kind: 'ai-review-postprocess',
    name: 'postprocess',
    contexts: JSON.parse(JSON.stringify(contexts)),
    cases
  }
}

describe('ai review golden', () => {
  it('writes goldens', async () => {
    expect(process.env.AIR_OUT, '需设 AIR_OUT').toBeTruthy()
    const outDir = path.resolve(process.env.AIR_OUT as string)
    await loadChampionNames()
    if (process.env.AIR_KIND === 'postprocess') {
      write(outDir, 'postprocess', postprocessGolden())
      console.log('写出 postprocess.golden.json')
      return
    }
    expect(process.env.PARITY_IN, '需设 PARITY_IN').toBeTruthy()
    const failed: string[] = []
    let written = 0
    const inputs = readInputs()
    if (process.env.AIR_SYNTHETIC === '1') {
      inputs.push({
        name: 'synthetic-ranked-notl',
        game: makeGame(420, 'CLASSIC', 11, false),
        slim: null
      })
      inputs.push({
        name: 'synthetic-aram-notl',
        game: makeGame(450, 'ARAM', 12, true),
        slim: null
      })
    }
    inputs.forEach(({ name, game, slim }, i) => {
      try {
        write(outDir, name, promptGolden(name, game, slim))
        written++
      } catch (err) {
        // 不打印名字（个人局的文件名是 gameId）：只报序号与原因
        failed.push(`#${i}: ${String(err)}`)
      }
    })
    console.log(
      `写出 ${written} 份提示词黄金，失败 ${failed.length}${failed.length ? '：' + failed.join('；') : ''}`
    )
    expect(failed).toEqual([])
    expect(written).toBeGreaterThan(0)
  })
})
