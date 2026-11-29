/**
 * Rust 对局分析对拍 · TS 黄金输出生成（临时脚本，子项目 2 删除）。
 *
 * 读 PARITY_IN 下每局输入，跑现有 TS，写 PARITY_OUT/<名>.golden.json：
 *   { version: 3, kind: 'lcu', name, input: { game, slim, championNames, spellNames, spellFallback },
 *     expected: { snapshot, remappedTimeline, timelineCards, teamContext, cardSelection, deaths, metrics, scores } }
 * - snapshot：P1 子集（去掉 timeline 与 players[].recentProfile），纯 TS、不带任何垫片
 * - timelineCards / teamContext / cardSelection（P2）：带 P1 已批准修复的垫片（见下），无时间线卡片时为 null
 * - deaths / metrics / scores（P3）：F1 垫片打开的快照的 timeline.deaths / timeline.metrics 与 scoreSnapshot（入库基准）；
 *   无时间线段时 deaths / metrics 为 null，scores 恒为数组。F4 只改名字，评分不读名字，不需要垫片
 *
 * 修复垫片（spec「已登记差异」里用户批准的 P1 修复，让 TS 期望值在卡片层已体现修复，登记项留在叶子字段）：
 * - P1-F1：vi.mock modeContext，开关 globalThis.__parityShimF1 打开时 queueId 400（非 CHERRY）按 420 分类；
 *   每局跑两次 buildMatchSnapshot，关闭时的结果给 snapshot，打开时的结果给 P2 段
 * - P1-F4：TS 拼名的 buildDisplayName 是 snapshot.ts 私有函数，mock 不到；改为用开关打开的快照重建 CardInput，
 *   先断言重建结果与 snapshot.timeline 逐字节相同，再把名册 name 换成 F4 规则重算卡片
 *
 * 输入（PARITY_IN）：
 * - 默认：除 champions.json 与 *.golden.json 外的 *.json，每个 { game, slim }（回归 fixture、dump_parity_corpus 导出）
 * - PARITY_FROM=golden：只读 kind 为 lcu 的 *.golden.json，取其 input.game / input.slim（入库派生黄金的再生成；sgp 黄金由 sgpGolden.eval.ts 负责）
 * - PARITY_NULL_SLIM=1：把每局 slim 置 null 并给名字加 -notl 后缀（无时间线评分分支黄金，如 regression-a-notl）
 * 英雄名：PARITY_IN/champions.json（[{ value, label }]）存在时用它，否则合成「测试英雄<id>」。
 *
 * 用法（在 rank-analysis-app/ 下）：
 *   PARITY_IN=<输入目录> PARITY_OUT=<输出目录> [PARITY_FROM=golden] \
 *     npx vitest run --config scripts/parity/vitest.parity.config.ts scripts/parity/golden.eval.ts
 */
import { describe, it, expect, vi } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'

// vi.mock 提升到 import 之前执行，工厂里不能引用外层变量——在工厂内部读环境变量与文件。
// champion-names 动态 import('@tauri-apps/api/core')，vi.mock 同样能拦截。
vi.mock('@tauri-apps/api/core', async () => {
  const nodeFs = await import('node:fs')
  const nodePath = await import('node:path')
  if (!process.env.PARITY_IN) throw new Error('需设 PARITY_IN（输入目录）')
  const file = nodePath.resolve(process.env.PARITY_IN, 'champions.json')
  const list = nodeFs.existsSync(file)
    ? JSON.parse(nodeFs.readFileSync(file, 'utf8'))
    : Array.from({ length: 999 }, (_, i) => ({ value: i + 1, label: `测试英雄${i + 1}` }))
  return { invoke: async (cmd: string) => (cmd === 'get_champion_options' ? list : null) }
})

// P1-F1 垫片：Rust classify_mode 把 400 并入排位类（RANKED_QUEUE_IDS 加 400）；排位类上下文不含 queueId，
// 故 classifyMode(420, m) 与 Rust classify_mode(400, m) 逐字段相同。CHERRY 分支两边都先于排位判断，排除。
vi.mock('@renderer/services/ai/shared/modeContext', async importOriginal => {
  const actual = await importOriginal<typeof import('@renderer/services/ai/shared/modeContext')>()
  return {
    ...actual,
    classifyMode: (queueId: number, gameMode: string) =>
      (globalThis as { __parityShimF1?: boolean }).__parityShimF1 === true &&
      queueId === 400 &&
      gameMode !== 'CHERRY'
        ? actual.classifyMode(420, gameMode)
        : actual.classifyMode(queueId, gameMode)
  }
})

import { getChampionName, loadChampionNames } from '@renderer/services/ai/champion-names'
import { buildMatchSnapshot, type MatchSnapshot } from '@renderer/services/ai/shared/snapshot'
import { SPELL_FALLBACK_NAME, SPELL_NAMES } from '@renderer/services/ai/shared/summonerSpells'
import {
  buildTeamContext,
  buildTimelineCards,
  selectCards,
  type CardInput,
  type PlayerTeamContext,
  type TimelineCard
} from '@renderer/services/ai/shared/timeline'
import { buildPuuidMap, remapTimeline } from '@renderer/services/ai/shared/timeline/remap'
import type { SlimTimeline } from '@renderer/services/ai/shared/timeline/types'
import type { Game } from '@renderer/types/domain/match'
import { scoreSnapshot } from '@renderer/services/ai/shared/scoring/match'
import type { AttributedDeath } from '@renderer/services/ai/shared/scoring/deathAttribution'
import type { TimelineMetricValues } from '@renderer/services/ai/shared/scoring/metrics'
import type { PlayerScore } from '@renderer/services/ai/shared/scoring/scorePlayers'

/** 黄金格式版本；改格式时同步改 Rust `match_analysis::parity::GOLDEN_VERSION` */
const GOLDEN_VERSION = 3
/** 不对拍的玩家字段：recentProfile 只在 AI 提示词路径传 profileMap 时有值 */
const OUT_OF_SCOPE_PLAYER_KEYS = new Set(['recentProfile'])

type SnapshotPlayer = MatchSnapshot['players'][number]

/**
 * P2 期望值；三者同时为 null 表示 TS snapshot.timeline 为 undefined（无时间线或卡片为空）
 * @property cardSelection - overview / players[pid] 为 selectCards 结果的 id
 */
interface P2Expected {
  timelineCards: TimelineCard[] | null
  teamContext: Record<number, PlayerTeamContext> | null
  cardSelection: {
    overview: string[]
    players: Record<string, string[]>
  } | null
}

/** 去掉不在范围内的玩家字段 */
function playerSubset(p: SnapshotPlayer): Record<string, unknown> {
  return Object.fromEntries(Object.entries(p).filter(([k]) => !OUT_OF_SCOPE_PLAYER_KEYS.has(k)))
}

/**
 * P1 对拍子集：顶层去掉 timeline，玩家去掉 recentProfile；经 JSON 往返（undefined 键消失、-0 变 0）
 * @param s - buildMatchSnapshot 的结果
 */
function p1Subset(s: MatchSnapshot): unknown {
  return JSON.parse(
    JSON.stringify({
      gameId: s.gameId,
      queueName: s.queueName,
      queueId: s.queueId,
      gameMode: s.gameMode,
      mapId: s.mapId,
      durationSeconds: s.durationSeconds,
      modeContext: s.modeContext,
      teams: s.teams.map(t => ({ ...t, players: t.players.map(playerSubset) })),
      players: s.players.map(playerSubset)
    })
  )
}

/** 快照参与者（与 snapshot.ts#getParticipants 同口径） */
function participantsOf(game: Game): Game['participants'] {
  return game.gameDetail?.participants?.length ? game.gameDetail.participants : game.participants
}

/** 快照身份（与 snapshot.ts#getParticipantIdentities 同口径） */
function identitiesOf(game: Game): Game['participantIdentities'] {
  return game.gameDetail?.participantIdentities?.length
    ? game.gameDetail.participantIdentities
    : game.participantIdentities
}

/** 本局英雄名；落到 `英雄<id>` 占位的不写，让 Rust 走同一兜底 */
function championNames(game: Game): Record<string, string> {
  const out: Record<string, string> = {}
  for (const { championId: id } of participantsOf(game)) {
    const name = getChampionName(id)
    if (name !== `英雄${id}`) out[String(id)] = name
  }
  return out
}

/** 打开 / 关闭 P1-F1 垫片 */
function setShimF1(on: boolean): void {
  ;(globalThis as { __parityShimF1?: boolean }).__parityShimF1 = on
}

/**
 * P1-F4 显示名规则（Rust input.rs#player_display_name 的 TS 镜像）：空串视同缺失，
 * gameName#tagLine → gameName → summonerName → 未知玩家
 */
function f4Name(
  player:
    { gameName?: string | null; tagLine?: string | null; summonerName?: string | null } | undefined
): string {
  const present = (v: string | null | undefined) =>
    typeof v === 'string' && v !== '' ? v : undefined
  const gameName = present(player?.gameName)
  const tagLine = present(player?.tagLine)
  if (gameName && tagLine) return `${gameName}#${tagLine}`
  if (gameName) return gameName
  return present(player?.summonerName) ?? '未知玩家'
}

/** participantId → F4 显示名；身份匹配同 snapshot.ts（identities[pid-1] ?? identities[index]），缺整条身份为 玩家<pid> */
function f4Names(game: Game): Map<number, string> {
  const ids = identitiesOf(game)
  return new Map(
    participantsOf(game).map((p, index) => {
      const identity = ids[p.participantId - 1] ?? ids[index]
      return [p.participantId, identity ? f4Name(identity.player) : `玩家${p.participantId}`]
    })
  )
}

/**
 * P3 期望值：快照时间线段里的阵亡归责 / 时间线指标，以及整局打分（入库基准与阈值）
 * @property deaths / metrics - TS snapshot.timeline 为 undefined 时为 null
 */
interface P3Expected {
  deaths: AttributedDeath[] | null
  metrics: Record<number, TimelineMetricValues> | null
  scores: PlayerScore[]
}

/**
 * P3 段（经 JSON 往返：undefined 键消失、-0 变 0）
 * @param s - buildMatchSnapshot 的结果（生成黄金时传 F1 垫片打开的那份）
 */
function p3Expected(s: MatchSnapshot): P3Expected {
  return JSON.parse(
    JSON.stringify({
      deaths: s.timeline?.deaths ?? null,
      metrics: s.timeline?.metrics ?? null,
      scores: scoreSnapshot(s)
    })
  ) as P3Expected
}

/**
 * P2 段：用开关打开的快照重建 CardInput（守卫：与 snapshot.timeline 逐字节相同），换 F4 名后重算
 * @param game - LCU 对局
 * @param remapped - remap 后的时间线
 * @param shimmed - F1 垫片打开时的 buildMatchSnapshot 结果
 */
function p2Expected(game: Game, remapped: SlimTimeline | null, shimmed: MatchSnapshot): P2Expected {
  if (!remapped || !shimmed.timeline) {
    return { timelineCards: null, teamContext: null, cardSelection: null }
  }
  const base: CardInput = {
    tl: remapped,
    roster: shimmed.players,
    hasLanes: shimmed.modeContext.hasLanes,
    hasItemBuild: shimmed.modeContext.hasItemBuild,
    mapId: shimmed.mapId
  }
  if (JSON.stringify(buildTimelineCards(base)) !== JSON.stringify(shimmed.timeline.cards)) {
    throw new Error('重建的 CardInput 算出的卡片与 buildMatchSnapshot 内部不一致')
  }
  if (JSON.stringify(buildTeamContext(base)) !== JSON.stringify(shimmed.timeline.teamContext)) {
    throw new Error('重建的 CardInput 算出的 teamContext 与 buildMatchSnapshot 内部不一致')
  }
  const names = f4Names(game)
  const input: CardInput = {
    ...base,
    roster: shimmed.players.map(p => ({ ...p, name: names.get(p.participantId) ?? p.name }))
  }
  const cards = buildTimelineCards(input)
  const pids = input.roster.map(p => p.participantId)
  return JSON.parse(
    JSON.stringify({
      timelineCards: cards,
      teamContext: buildTeamContext(input),
      cardSelection: {
        overview: selectCards(cards, { mode: 'overview' }).map(c => c.id),
        players: Object.fromEntries(
          pids.map(pid => [
            String(pid),
            selectCards(cards, { mode: 'player', participantId: pid }).map(c => c.id)
          ])
        )
      }
    })
  ) as P2Expected
}

describe('parity golden', () => {
  it('writes one golden per input game', async () => {
    expect(process.env.PARITY_IN, '需设 PARITY_IN').toBeTruthy()
    expect(process.env.PARITY_OUT, '需设 PARITY_OUT').toBeTruthy()
    const inDir = path.resolve(process.env.PARITY_IN as string)
    const outDir = path.resolve(process.env.PARITY_OUT as string)
    const fromGolden = process.env.PARITY_FROM === 'golden'
    await loadChampionNames()
    fs.mkdirSync(outDir, { recursive: true })

    const files = fs
      .readdirSync(inDir)
      .filter(f =>
        fromGolden
          ? f.endsWith('.golden.json')
          : f.endsWith('.json') && f !== 'champions.json' && !f.endsWith('.golden.json')
      )
      .sort()
    let written = 0
    let cardCount = 0
    let scoreCount = 0
    let skippedNonLcu = 0
    const failed: string[] = []
    for (const file of files) {
      const nullSlim = process.env.PARITY_NULL_SLIM === '1'
      const name =
        file.replace(fromGolden ? /\.golden\.json$/ : /\.json$/, '') + (nullSlim ? '-notl' : '')
      try {
        const raw = JSON.parse(fs.readFileSync(path.join(inDir, file), 'utf8'))
        if (fromGolden && raw.kind !== 'lcu') {
          skippedNonLcu++
          continue
        }
        const { game, slim } = (fromGolden ? raw.input : raw) as {
          game: Game
          slim?: SlimTimeline | null
        }
        const remapped = slim && !nullSlim ? remapTimeline(slim, buildPuuidMap(game)) : null
        setShimF1(false)
        const snapshot = buildMatchSnapshot(game, undefined, remapped)
        let shimmed: MatchSnapshot
        setShimF1(true)
        try {
          shimmed = buildMatchSnapshot(game, undefined, remapped)
        } finally {
          setShimF1(false)
        }
        if (
          game.queueId !== 400 &&
          JSON.stringify(p1Subset(shimmed)) !== JSON.stringify(p1Subset(snapshot))
        ) {
          throw new Error('F1 垫片改动了非 400 局的快照')
        }
        if (
          game.queueId !== 400 &&
          JSON.stringify([shimmed.timeline?.cards, shimmed.timeline?.teamContext]) !==
            JSON.stringify([snapshot.timeline?.cards, snapshot.timeline?.teamContext])
        ) {
          throw new Error('F1 垫片改动了非 400 局的时间线卡片或队伍上下文')
        }
        const p3 = p3Expected(shimmed)
        if (game.queueId !== 400 && JSON.stringify(p3) !== JSON.stringify(p3Expected(snapshot))) {
          throw new Error('F1 垫片改动了非 400 局的阵亡归责、时间线指标或评分')
        }
        const p2 = p2Expected(game, remapped, shimmed)
        cardCount += p2.timelineCards?.length ?? 0
        scoreCount += p3.scores.length
        const golden = {
          version: GOLDEN_VERSION,
          kind: 'lcu',
          name,
          input: {
            game,
            slim: nullSlim ? null : (slim ?? null),
            championNames: championNames(game),
            spellNames: SPELL_NAMES,
            spellFallback: SPELL_FALLBACK_NAME
          },
          expected: { snapshot: p1Subset(snapshot), remappedTimeline: remapped, ...p2, ...p3 }
        }
        fs.writeFileSync(path.join(outDir, `${name}.golden.json`), JSON.stringify(golden))
        written++
      } catch (err) {
        failed.push(`${file}: ${String(err)}`)
      }
    }
    console.log(
      `写出 ${written} 份黄金（时间线卡片共 ${cardCount} 张，评分共 ${scoreCount} 人），失败 ${failed.length}${failed.length ? '：' + failed.join('；') : ''}`
    )
    if (skippedNonLcu > 0) console.log(`跳过 ${skippedNonLcu} 份非 lcu 黄金`)
    expect(failed).toEqual([])
    expect(written).toBeGreaterThan(0)
  })
})
