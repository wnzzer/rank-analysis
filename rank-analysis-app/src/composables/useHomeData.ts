/** 新首页数据入口。各接口独立启动，筛选仅作用于列表，不影响近况和 LP 走势。 */
import { computed, onScopeDispose, shallowRef, watch, type Ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { collectAssetIds } from '@renderer/components/record/collectAssetIds'
import {
  HIDDEN_MMR_UPDATED_EVENT,
  type RankedQueueType,
  type HiddenMmr
} from '@renderer/services/hiddenMmr'
import {
  getAssetDetailsByIpc,
  getConfigByIpc,
  getGameModesByIpc,
  putConfigByIpc
} from '@renderer/services/ipc'
import type { MatchHistory } from '@renderer/types/domain/match'
import type { UserTag } from '@renderer/types/domain/analysis'
import type { Rank, RecentWinRate, Summoner } from '@renderer/types/domain/player'
import type { championOption } from '@renderer/types/domain/champion'
import {
  championPool,
  homeDays,
  homeRow,
  homeTeams,
  laneSummary,
  lpTrend,
  matchesFilter,
  rankSummary,
  recentGames,
  recentSummary,
  compactAmount,
  kdaText,
  type Catalog,
  type LpPoint,
  type Position
} from '@renderer/utils/homeData'
import { winRate } from '@renderer/utils/rank'
import { isRemake, percentText } from '@renderer/utils/recordStats'
import { dependent, project, useHomeBlock } from './useHomeBlock'

/** 读取偏好不阻塞首屏。用户已操作时，迟到的配置不能覆盖当前选择。 */
function preference(key: string, initial: number) {
  const choice = shallowRef<number>()
  const saved = useHomeBlock(async () => {
    const value = choice.value
    if (value == null) return getConfigByIpc<number>(key)
    await putConfigByIpc(key, value)
    return value
  })
  const restored = shallowRef(initial)
  watch(saved, state => {
    if (state.status === 'success' && Number.isInteger(state.data)) restored.value = state.data
  })
  const value = computed({
    get: () => choice.value ?? restored.value,
    set: (n: number) => {
      choice.value = n
    }
  })
  const ready = computed(() => choice.value != null || saved.value.status !== 'loading')
  return { value, saved, ready }
}

// 后端召唤师资料没有 platformIdCn 和 profileIconKey，大区须单独请求。
type Profile = Pick<Summoner, 'gameName' | 'tagLine' | 'summonerLevel' | 'profileIconId' | 'puuid'>

export interface HomeQuery {
  name: string
  region?: string
}

/** login 来自 useGameState().summoner。跨区只走 SGP，不读取本区同名玩家或自己的 LP。 */
export function useHomeData(
  query: Readonly<Ref<HomeQuery>>,
  login: Readonly<Ref<Pick<Summoner, 'gameName' | 'tagLine' | 'puuid'> | null | undefined>>
) {
  const {
    value: mode,
    saved: modeSaved,
    ready: modeReady
  } = preference('settings.user.selectMode', 0)
  const { value: queue, saved: queueSaved } = preference('settings.user.homeQueue', 0)
  const { value: champion, saved: championSaved } = preference('settings.user.homeChampion', -1)
  const playerName = computed(() => query.value.name)
  const playerRegion = computed(() => query.value.region ?? '')
  const local = computed(() => (playerRegion.value ? '' : playerName.value))
  const summoner = useHomeBlock(() =>
    local.value ? invoke<Profile>('get_summoner_by_name', { name: local.value }) : null
  )
  const platform = useHomeBlock(async () => {
    const name = playerName.value
    const region = playerRegion.value
    if (!name) return null
    if (!region) return invoke<string>('get_platform_name_by_name', { name })
    const regions = await invoke<{ label: string; value: string }[]>('get_sgp_regions')
    return regions.find(r => r.value === region)?.label ?? region
  })
  const rank = useHomeBlock(() =>
    local.value ? invoke<Rank>('get_rank_by_name', { name: local.value }) : null
  )
  const tag = useHomeBlock(() =>
    local.value && modeReady.value
      ? invoke<UserTag>('get_user_tag_by_name', { name: local.value, mode: mode.value })
      : null
  )
  const friends = project(tag, t => t.recentData.friendAndDispute.friendsSummoner)
  const tags = project(tag, t => t.tag)
  const modes = useHomeBlock(getGameModesByIpc)
  const filters = project(modes, options => {
    const commonIds = [0, 420, 440, 450]
    return {
      common: commonIds.flatMap(id => options.filter(option => option.value === id)),
      more: options.filter(option => !commonIds.includes(option.value))
    }
  })
  const champions = useHomeBlock(() => invoke<championOption[]>('get_champion_options'))
  const history = useHomeBlock(async () => {
    const name = playerName.value
    const region = playerRegion.value
    if (!name) return null
    const matches = region
      ? await invoke<MatchHistory>('get_sgp_match_history_by_name', {
          name,
          region,
          begIndex: 0,
          count: 50
        })
      : await invoke<MatchHistory>('get_match_history_by_name', { name, begIndex: 0, endIndex: 49 })
    return matches.games.games
  })
  const rivals = project(tag, t => {
    // 斗魂中双方可能同时落败，优先取本人逐局结果。战绩缺失时沿用对手汇总反算。
    const games = new Map(history.value.data?.map(g => [g.gameId, g]))
    return t.recentData.friendAndDispute.disputeSummoner.map(
      ({ Summoner, OneGamePlayer, wins, losses }) => {
        const opposed = OneGamePlayer.filter(g => !g.isMyTeam)
        let myWins = opposed.length ? 0 : losses
        let myLosses = opposed.length ? 0 : wins
        for (const encounter of opposed) {
          const game = games.get(encounter.gameId)
          if (game && isRemake(game)) continue
          if (game?.participants[0].stats.win ?? !encounter.win) myWins++
          else myLosses++
        }
        return { Summoner, OneGamePlayer, myWins, myLosses, myWinRate: winRate(myWins, myLosses) }
      }
    )
  })
  const average = project(tag, ({ recentData: s }) => {
    const { selectWins: wins, selectLosses: losses } = s
    return wins + losses
      ? {
          stats: s,
          wins,
          losses,
          rate: winRate(wins, losses),
          kda: kdaText(s.kda),
          participation: percentText(s.groupRate),
          damage: compactAmount(s.averageDamageDealtToChampions),
          damageShare: percentText(s.damageDealtToChampionsRate),
          gold: compactAmount(s.averageGold),
          goldShare: percentText(s.goldRate)
        }
      : null
  })
  const recent = project(history, recentGames)
  const summary = project(recent, recentSummary)
  const ratings = project(summary, s => s.ratings)
  const rift = project(recent, games => games.filter(g => g.mapId === 11))
  const lanes = dependent(rift, async games =>
    laneSummary(games, await invoke<Position[]>('infer_positions', { games }))
  )

  const self = computed(() => {
    const me = login.value
    if (!local.value || !me?.puuid) return null
    const player = summoner.value.data
    const same = player ? player.puuid === me.puuid : local.value === `${me.gameName}#${me.tagLine}`
    return same ? me.puuid : null
  })
  function ranked(queueType: RankedQueueType, id: number) {
    const tier = project(rank, r => rankSummary(r.queueMap[queueType]))
    const rate = useHomeBlock(async () => {
      if (!local.value) return null
      const data = await invoke<RecentWinRate>('get_win_rate_by_name_mode', {
        name: local.value,
        mode: id
      })
      return data.wins + data.losses ? data : null
    })
    const mmr = useHomeBlock(() =>
      self.value ? invoke<HiddenMmr>('get_hidden_mmr', { puuid: self.value, queueType }) : null
    )
    const lp = useHomeBlock(() =>
      self.value ? invoke<LpPoint[]>('get_lp_history', { puuid: self.value, queueType }) : null
    )
    const trend = project(lp, records => lpTrend(records, history.value.data ?? [], id))
    return { tier, rate, mmr, lp, trend }
  }
  const solo = ranked('RANKED_SOLO_5x5', 420)
  const flex = ranked('RANKED_FLEX_SR', 440)
  const off = listen<RankedQueueType>(HIDDEN_MMR_UPDATED_EVENT, event => {
    const target = event.payload === 'RANKED_SOLO_5x5' ? solo : flex
    target.mmr.value.retry()
    target.lp.value.retry()
  }).catch(error => console.warn('监听 LP 更新失败', error))
  onScopeDispose(() => void off.then(stop => stop?.()))

  const ids = project(history, games => {
    const assets = collectAssetIds(games)
    const spells = new Set(assets.spells)
    for (const g of games)
      for (const p of g.gameDetail?.participants ?? []) {
        if (p.spell1Id > 0) spells.add(p.spell1Id)
        if (p.spell2Id > 0) spells.add(p.spell2Id)
      }
    return { ...assets, spells: [...spells] }
  })
  function assets(kind: 'item' | 'spell' | 'perk') {
    return dependent(ids, list => {
      const values = list[`${kind}s`]
      return values.length ? getAssetDetailsByIpc(kind, values) : null
    })
  }
  const items = assets('item')
  const spells = assets('spell')
  const perks = assets('perk')
  const catalog = computed<Catalog>(() => ({
    champion: new Map(
      champions.value.data?.map(c => [c.value, { id: c.value, name: c.label, description: '' }])
    ),
    item: new Map(items.value.data?.map(d => [d.id, d])),
    spell: new Map(spells.value.data?.map(d => [d.id, d])),
    perk: new Map(perks.value.data?.map(d => [d.id, d]))
  }))
  const pool = project(recent, games => championPool(games, catalog.value))
  const rows = project(history, games => {
    const points = [...(solo.lp.value.data ?? []), ...(flex.lp.value.data ?? [])]
    const byId = new Map(points.map(p => [p.gameId, p]))
    return games
      .filter(g => matchesFilter(g, queue.value, champion.value))
      .map(g => homeRow(g, catalog.value, byId.get(g.gameId)))
  })
  const days = project(rows, list => homeDays(list, new Date()))
  const selectedId = shallowRef<number | null>(null)
  const selected = project(
    rows,
    list => list.find(row => row.game.gameId === selectedId.value) ?? null
  )
  const teams = project(selected, row => homeTeams(row.game, catalog.value))
  watch(query, () => {
    selectedId.value = null
  })
  function resetFilters() {
    queue.value = 0
    champion.value = -1
  }
  return {
    query,
    summoner,
    platform,
    rank,
    solo,
    flex,
    tag,
    tags,
    average,
    friends,
    rivals,
    modes,
    filters,
    champions,
    history,
    recent,
    summary,
    ratings,
    lanes,
    pool,
    items,
    spells,
    perks,
    rows,
    days,
    selectedId,
    selected,
    teams,
    mode,
    queue,
    champion,
    resetFilters,
    preferences: { mode: modeSaved, queue: queueSaved, champion: championSaved }
  }
}

export type HomeData = ReturnType<typeof useHomeData>
