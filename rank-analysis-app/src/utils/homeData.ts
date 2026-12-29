/** 首页数据投影。战绩按新到旧传入，走势图按旧到新输出。 */
import { formatDateTime } from '@renderer/composables/useDateFormat'
import type { RankedQueueType } from '@renderer/services/hiddenMmr'
import type { AssetDetail } from '@renderer/services/ipc'
import type { Game, Participant } from '@renderer/types/domain/match'
import type { QueueInfo } from '@renderer/types/domain/player'
import { formatTierText, hasRealTier, isHighTier, winRate } from './rank'
import { isRemake, percentText, recordStats } from './recordStats'

export interface LpPoint {
  gameId: number
  queueType: RankedQueueType
  tierAfter: string
  tierCn: string
  divisionAfter: string
  lpAfter: number
  score: number | null
  delta: number
  timestamp: number
  source: 'notification' | 'snapshot'
}

export function rankSummary(info: QueueInfo) {
  const lp = hasRealTier(info) ? info.leaguePoints : null
  const tier = isHighTier(info.tier) ? info.tierCn : formatTierText(info)
  return { info, tier, lp, text: lp == null ? tier : `${tier} ${lp} LP` }
}

export function signedLp(n: number) {
  return n === 0 ? '±0' : n > 0 ? `+${n}` : `−${-n}`
}

/** 只有战绩能证明漏记了哪一局。保留窗口之外的结算点，不用当前 LP 反推。 */
export function lpTrend(records: LpPoint[], games: Game[], queue: number) {
  if (!records.length) return []
  const recorded = new Set(records.map(p => p.gameId))
  const ranked = games.filter(g => g.queueId === queue && !isRemake(g))
  const points: { gameId: number; point: LpPoint | null }[] = records.map(point => ({
    gameId: point.gameId,
    point
  }))
  // 从最近的已知锚点插入漏记的局，战绩和本地采集可能不同步。
  let index = points.length
  for (const g of ranked) {
    if (recorded.has(g.gameId)) index = points.findIndex(p => p.gameId === g.gameId)
    else points.splice(index, 0, { gameId: g.gameId, point: null })
  }
  return points.slice(-50).map(({ gameId, point }) => ({
    gameId,
    point,
    score: point?.score ?? null,
    label: point
      ? [
          point.tierCn,
          isHighTier(point.tierAfter) ? '' : point.divisionAfter,
          `${point.lpAfter} LP`
        ]
          .filter(Boolean)
          .join(' ')
      : null
  }))
}

export function compactAmount(n: number) {
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}m`
  if (n >= 1000) return `${(n / 1000).toFixed(n >= 1e5 ? 0 : 1)}k`
  return String(n)
}

export function kdaText(kda: number) {
  return kda.toFixed(kda >= 10 ? 0 : 1)
}

const labels = { champion: '英雄', item: '装备', spell: '技能', perk: '海克斯' }
export type Catalog = Partial<Record<keyof typeof labels, Map<number, AssetDetail>>>

/** 空装备槽与未知资源分开，fallback 为真时不发起图片请求。 */
export function homeAsset(catalog: Catalog, kind: keyof Catalog, id: number) {
  const detail = catalog[kind]?.get(id)
  return {
    id,
    kind,
    detail,
    empty: kind === 'item' && !id,
    fallback: !detail?.name,
    name: detail?.name || `${labels[kind]} #${id}`
  }
}

function playerData(p: Participant, game: Game, catalog: Catalog) {
  const { kills, deaths, assists, totalDamageDealtToChampions } = p.stats
  return {
    player: p,
    champion: homeAsset(catalog, 'champion', p.championId),
    spells: [p.spell1Id, p.spell2Id].map(id => homeAsset(catalog, 'spell', id)),
    quick: isRemake(game) ? undefined : game.quickScores?.[p.participantId],
    damage: compactAmount(totalDamageDealtToChampions),
    kda: kdaText((kills + assists) / Math.max(1, deaths))
  }
}

/** 本局按队伍归组，斗魂保留所有小队；详情缺失时不伪造队员。 */
export function homeTeams(game: Game, catalog: Catalog = {}) {
  const teams = new Map<number, ReturnType<typeof member>[]>()
  function member(p: Participant, i: number) {
    const identity = game.gameDetail.participantIdentities?.[i]?.player
    const name = identity?.gameName
      ? [identity.gameName, identity.tagLine].filter(Boolean).join('#')
      : identity?.summonerName
    return {
      ...playerData(p, game, catalog),
      identity,
      name,
      self: p.participantId === game.participants[0].participantId
    }
  }
  game.gameDetail?.participants?.forEach((p, i) => {
    const id = (game.gameMode === 'CHERRY' && p.stats.playerSubteamId) || p.teamId
    if (!teams.has(id)) teams.set(id, [])
    teams.get(id)?.push(member(p, i))
  })
  return Array.from(teams, ([id, players]) => ({ id, players }))
}

export function homeRow(game: Game, catalog: Catalog = {}, lp?: LpPoint) {
  const p = game.participants[0]
  const s = p.stats
  const arena = game.gameMode === 'CHERRY'
  const hex = game.queueId === 2400 || game.queueId === 2450
  const review = recordStats(game, compactAmount, hex)
  const { remake, conversion, places, participation } = review
  const time = formatDateTime(Date.parse(game.gameCreationDate))
  const result = remake
    ? '重开 · 不评分'
    : arena && s.subteamPlacement > 0
      ? `第 ${s.subteamPlacement} 名`
      : s.win
        ? '胜利'
        : '失败'
  const items = [s.item0, s.item1, s.item2, s.item3, s.item4, s.item5, s.item6].map(id =>
    homeAsset(catalog, 'item', id)
  )
  const augments = [
    s.playerAugment1,
    s.playerAugment2,
    s.playerAugment3,
    s.playerAugment4,
    s.playerAugment5,
    s.playerAugment6
  ]
    .filter(id => id > 0)
    .map(id => homeAsset(catalog, 'perk', id))
  return {
    ...playerData(p, game, catalog),
    game,
    items,
    augments,
    usesAugments: hex || arena,
    mode: hex ? '海克斯' : game.queueName || game.gameMode,
    result,
    review,
    time,
    clock: time.slice(11),
    day: time.slice(0, 10),
    minutes: (remake ? Math.floor : Math.ceil)(game.gameDuration / 60),
    conversion: remake ? null : parseInt(conversion, 10) > 999 ? '999%+' : conversion,
    details:
      participation.value && !places.some(x => x.name === participation.name)
        ? [...places, participation]
        : places,
    lp: remake ? undefined : lp
  }
}

export type HomeRow = ReturnType<typeof homeRow>

/** 统计窗口固定取最近 20 局，再排除重开；缺评分可计胜负，不拉低均分。 */
export function recentGames(games: Game[]) {
  return games.slice(0, 20).filter(g => !isRemake(g))
}

function totals(games: Game[]) {
  const wins = games.filter(g => g.participants[0].stats.win).length
  const losses = games.length - wins
  return { wins, losses, rate: winRate(wins, losses) }
}

export function recentSummary(games: Game[]) {
  const ratings = games.flatMap(g => {
    const score = g.quickScores?.[g.participants[0].participantId]
    return score ? [{ gameId: g.gameId, win: g.participants[0].stats.win, ...score }] : []
  })
  const average = ratings.length
    ? ratings.reduce((sum, s) => sum + s.rating, 0) / ratings.length
    : null
  return { ...totals(games), ratings, average }
}

export function championPool(games: Game[], catalog: Catalog = {}) {
  const groups = new Map<number, Game[]>()
  for (const g of games) {
    const id = g.participants[0].championId
    groups.set(id, [...(groups.get(id) ?? []), g])
  }
  return Array.from(groups, ([id, list]) => {
    const sum = (key: 'kills' | 'deaths' | 'assists') =>
      list.reduce((n, g) => n + g.participants[0].stats[key], 0)
    const { wins, losses, rate, average } = recentSummary(list)
    return {
      ...homeAsset(catalog, 'champion', id),
      games: list.length,
      wins,
      losses,
      rate,
      average,
      kda: kdaText((sum('kills') + sum('assists')) / Math.max(1, sum('deaths')))
    }
  }).sort((a, b) => b.games - a.games || b.wins - a.wins)
}

const lanes = { TOP: '上单', JUNGLE: '打野', MIDDLE: '中路', BOTTOM: '下路', UTILITY: '辅助' }
export type Position = keyof typeof lanes | 'UNKNOWN'

export function laneSummary(rift: Game[], positions: Position[]) {
  return Object.entries(lanes).flatMap(([pos, name]) => {
    const list = rift.filter((_, i) => positions[i] === pos)
    return list.length
      ? [
          {
            pos,
            name,
            games: list.length,
            ...totals(list),
            share: percentText((list.length / rift.length) * 100)
          }
        ]
      : []
  })
}

// 与 Rust constant::game::QUEUE_ID_CANONICAL 一致，模式选项已按组去重。
const aliases: Record<number, number> = { 430: 400, 490: 400, 870: 830, 880: 840, 890: 850 }
export function matchesFilter(g: Game, queue: number, champion: number) {
  return (
    (queue <= 0 || (aliases[queue] ?? queue) === (aliases[g.queueId] ?? g.queueId)) &&
    (champion <= 0 || champion === g.participants[0].championId)
  )
}

export function homeDays(rows: HomeRow[], now: Date) {
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  const key = (date: Date) => formatDateTime(date.getTime()).slice(0, 10)
  const groups = new Map<string, HomeRow[]>()
  for (const row of rows) groups.set(row.day, [...(groups.get(row.day) ?? []), row])
  return Array.from(groups, ([day, list]) => {
    const date = new Date(day + 'T00:00:00')
    const label =
      day === key(now)
        ? '今天'
        : day === key(yesterday)
          ? '昨天'
          : `${date.getMonth() + 1}月${date.getDate()}日 周${'日一二三四五六'[date.getDay()]}`
    const valid = list.filter(r => !r.review.remake)
    const lp = (queue: number) => {
      const ranked = valid.filter(r => r.game.queueId === queue)
      if (!ranked.length || ranked.some(r => !r.lp)) return null
      return ranked.reduce((n, r) => n + (r.lp?.delta ?? 0), 0)
    }
    return {
      key: day,
      label,
      rows: list,
      ...totals(valid.map(r => r.game)),
      soloLp: lp(420),
      flexLp: lp(440)
    }
  })
}

/** 老接口把重开也计入胜负。仅在战绩窗口与接口计数吻合时剔除，避免跨刷新误扣。 */
export function withoutRemakes(wins: number, losses: number, games: Game[], mode: number) {
  const selected = games.filter(g => matchesFilter(g, mode, -1))
  const all = totals(selected)
  if (all.wins === wins && all.losses === losses) {
    const counted = totals(selected.filter(g => !isRemake(g)))
    wins = counted.wins
    losses = counted.losses
  }
  return wins + losses ? { wins, losses, winRate: winRate(wins, losses) } : null
}
