/** 合成战绩与独立的 IPC 替身，不依赖本地客户端和缓存。 */
import { effectScope, ref, type Ref } from 'vue'
import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Game, Participant } from '@renderer/types/domain/match'
import { defaultQueueInfo, defaultRank } from '@renderer/types/domain/player'
import { defaultUserTag } from '@renderer/types/domain/analysis'
import {
  championPool,
  compactAmount,
  homeDays,
  homeRow,
  homeTeams,
  kdaText,
  lpTrend,
  matchesFilter,
  rankSummary,
  recentGames,
  recentSummary,
  signedLp,
  type LpPoint
} from '@renderer/utils/homeData'
import { useHomeData, type HomeQuery } from './useHomeData'

const ipc = vi.hoisted(() => vi.fn())
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc }))
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => vi.fn() }))

function game(id = 1, patch: Partial<Game> = {}): Game {
  const me = {
    participantId: 7,
    teamId: 200,
    championId: 91,
    spell1Id: 41,
    spell2Id: 42,
    stats: {
      kills: 2,
      deaths: 1,
      assists: 3,
      win: true,
      groupRate: 0,
      item0: 71,
      item1: 0,
      goldEarned: 100,
      totalDamageDealtToChampions: 1500,
      playerAugment1: 81
    }
  } as Participant
  return {
    gameId: id,
    gameCreationDate: '2026-02-02T16:05:00Z',
    gameDuration: 301,
    gameMode: 'CLASSIC',
    queueId: 420,
    mapId: 11,
    participants: [me],
    gameDetail: {
      participants: [{ ...me, teamId: 100, participantId: 1 }, me],
      participantIdentities: [
        { player: { gameName: '样本甲', tagLine: 'A' } },
        { player: { gameName: '样本乙', tagLine: 'B' } }
      ]
    },
    quickScores: {
      7: {
        rating: 8,
        label: '优秀',
        award: 'MVP',
        summary: '样本简评',
        participation: 48,
        standing: {
          size: 5,
          highlight: 'taken',
          damage: 1,
          gold: 2,
          taken: 1,
          participation: 3,
          heal: 2
        }
      }
    },
    ...patch
  } as Game
}

function point(gameId: number): LpPoint {
  return {
    gameId,
    queueType: 'RANKED_SOLO_5x5',
    tierAfter: 'MASTER',
    tierCn: '超凡大师',
    divisionAfter: 'I',
    lpAfter: 14,
    score: 2814,
    delta: 14,
    timestamp: 0,
    source: 'notification'
  }
}

describe('首页统计', () => {
  it('按本地午夜分天和显示时间', () => {
    const now = new Date(2026, 1, 3, 12)
    const rows = [new Date(2026, 1, 3, 0, 5), new Date(2026, 1, 2, 23, 59)].map((date, i) =>
      homeRow(game(i, { gameCreationDate: date.toISOString() }))
    )
    expect(rows.map(r => r.clock)).toEqual(['00:05', '23:59'])
    expect(homeDays(rows, now).map(d => [d.key, d.label])).toEqual([
      ['2026-02-03', '今天'],
      ['2026-02-02', '昨天']
    ])
  })
  it('参团取评分并封顶，海克斯不显示视野', () => {
    const g = game()
    expect(homeRow(g).details[3]).toMatchObject({ name: '参团', value: '48%', rank: 3 })
    const score = g.quickScores![7]
    score.participation = 102.9
    score.standing!.highlight = 'vision'
    score.standing!.vision = 1
    g.queueId = 2400
    expect(homeRow(g)).toMatchObject({ mode: '海克斯', usesAugments: true, augments: [{ id: 81 }] })
    expect(homeRow(g).details[2]).toMatchObject({ name: '参团', value: '100%' })
  })
  it('不足20局按实算负场，缺分不拉低均分，英雄按场次排序', () => {
    const loss = game(2, { quickScores: undefined })
    loss.participants[0].stats.win = false
    const other = game(3)
    other.participants[0].championId = 92
    const games = [other, loss, game()]
    expect(recentSummary(games)).toMatchObject({ wins: 2, losses: 1, average: 8 })
    expect(championPool(games)[0]).toMatchObject({
      id: 91,
      games: 2,
      rate: 50,
      kda: '5.0',
      average: 8
    })
    expect(recentGames(Array(25).fill(loss))).toHaveLength(20)
    expect(homeRow(loss).review.reason).toBe('本局暂无评分数据')
  })
  it.each(['MASTER', 'GRANDMASTER', 'CHALLENGER'])('%s 只显示一次 LP', tier => {
    expect(
      rankSummary({
        ...defaultQueueInfo(),
        tier,
        tierCn: '测试段位',
        division: 'I',
        leaguePoints: 2847
      }).text
    ).toBe('测试段位 2847 LP')
  })
  it('无段位不附带 LP', () => {
    expect(rankSummary(defaultQueueInfo())).toMatchObject({ text: '无段位', lp: null })
  })
  it('重开不计胜负、评分和节奏条，300秒照常', () => {
    const remake = game(2, { gameDuration: 299 })
    const short = game(1, { gameDuration: 300 })
    const rows = [homeRow(remake), homeRow(short)]
    expect(rows[0]).toMatchObject({
      result: '重开 · 不评分',
      minutes: 4,
      quick: undefined,
      details: [],
      conversion: null
    })
    expect(rows[1]).toMatchObject({ minutes: 5, quick: { rating: 8 } })
    expect(homeDays(rows, new Date())[0]).toMatchObject({ wins: 1, losses: 0 })
    expect(recentSummary(recentGames([remake, short])).ratings).toHaveLength(1)
  })
  it('斗魂展示名次，双方按参赛编号关联评分', () => {
    const g = game(1, { gameMode: 'CHERRY' })
    g.participants[0].stats.subteamPlacement = 4
    expect(homeRow(g).result).toBe('第 4 名')
    const teams = homeTeams(g)
    expect(teams[0].players[0]).toMatchObject({ self: false, quick: undefined })
    expect(teams[1].players[0]).toMatchObject({
      self: true,
      name: '样本乙#B',
      quick: { rating: 8 }
    })
  })
  it('未知英雄按编号加载头像，装备技能标记备用图，空槽单独标记', () => {
    const row = homeRow(game())
    expect(row.champion).toMatchObject({
      name: '英雄 #91',
      fallback: false,
      url: expect.stringMatching(/\/champion\/91$/)
    })
    expect(row.items[0]).toMatchObject({ name: '装备 #71', fallback: true, empty: false })
    expect(row.items[1].empty).toBe(true)
    expect(row.spells[0]).toMatchObject({ name: '技能 #41', fallback: true })
  })
  it('LP 只标两次结算之间的漏局', () => {
    const trend = lpTrend(
      [point(2), point(4)],
      [5, 4, 3, 2, 1].map(id => game(id)),
      420
    )
    expect(trend.map(p => [p.gameId, p.score])).toEqual([
      [2, 2814],
      [3, null],
      [4, 2814]
    ])
  })
  it('LP 无记录为空，漏局断线，当日合计不猜', () => {
    const games = [game(3), game(2), game(1)]
    expect(lpTrend([], games, 420)).toEqual([])
    const trend = lpTrend([point(1), point(3)], games, 420)
    expect(trend.map(p => p.score)).toEqual([2814, null, 2814])
    expect(trend[1]).toMatchObject({ gameId: 2, point: null })
    expect(trend[2].label).toBe('超凡大师 14 LP')
    const rows = games.map(g => homeRow(g, {}, g.gameId === 2 ? undefined : point(g.gameId)))
    expect(homeDays(rows, new Date())[0].soloLp).toBeNull()
    expect(homeDays([rows[0], rows[2]], new Date())[0].soloLp).toBe(28)
  })
  it('大数缩写、伤转上限和正负号', () => {
    expect([999, 56400, 108300, 1158000].map(compactAmount)).toEqual([
      '999',
      '56.4k',
      '108k',
      '1.2m'
    ])
    expect(homeRow(game())).toMatchObject({
      minutes: 6,
      conversion: '999%+',
      review: { conversion: '1500%' }
    })
    expect([0, 12, -11].map(signedLp)).toEqual(['±0', '+12', '−11'])
    expect(kdaText(12.1)).toBe('12')
    expect(matchesFilter(game(1, { queueId: 490 }), 400, 91)).toBe(true)
  })
})

describe('首页接口', () => {
  const login = ref({ gameName: '演示', tagLine: 'TEST', puuid: 'sample-self' })
  let scope: ReturnType<typeof effectScope>
  let query: Ref<HomeQuery>
  let responses: Record<string, unknown>
  beforeEach(() => {
    scope = effectScope()
    query = ref({ name: '演示#TEST' })
    const tag = defaultUserTag()
    tag.recentData.selectWins = 1
    responses = {
      get_config: null,
      get_platform_name_by_name: '测试区',
      get_summoner_by_name: login.value,
      get_match_history_by_name: { games: { games: [game()] } },
      get_game_modes: [{ label: '全部', value: 0 }],
      get_user_tag_by_name: tag,
      get_rank_by_name: defaultRank(),
      get_champion_options: [{ label: '样本英雄', value: 91 }],
      get_win_rate_by_name_mode: { wins: 1, losses: 0, winRate: 100 },
      get_hidden_mmr: { status: 'lobby', equivalent: '样本段位', have: 1, need: 3 },
      get_lp_history: [point(1)],
      infer_positions: ['TOP'],
      get_asset_details: [{ id: 71, name: '样本装备' }]
    }
    ipc.mockReset().mockImplementation(async (cmd: string) => responses[cmd])
  })
  afterEach(() => scope.stop())
  function start() {
    return scope.run(() => useHomeData(query, login))!
  }
  it('大区使用正式接口，模式缺大乱斗不影响其他区块，lobby 保留初步估算', async () => {
    const h = start()
    await flushPromises()
    expect(h.platform.value.data).toBe('测试区')
    expect(h.filters.value.data?.common).toEqual([{ label: '全部', value: 0 }])
    expect(h.teams.value.status).toBe('empty')
    h.selectedId.value = 1
    expect(h.teams.value.data?.[1].players[0].self).toBe(true)
    expect(h.solo.mmr.value.data).toMatchObject({ status: 'lobby', have: 1 })
    expect(h.solo.trend.value.data?.[0].score).toBe(2814)
    expect(h.days.value.data?.[0].soloLp).toBe(14)
    expect(h.pool.value.data?.[0].name).toBe('样本英雄')
    expect(h.lanes.value.data?.[0].share).toBe('100%')
    expect(h.rows.value.data?.[0].items[0].fallback).toBe(false)
    expect(h.friends.value.status).toBe('empty')
    expect(h.average.value.status).toBe('success')
  })
  it('无对局和全重开都不产生假均分或胜负', async () => {
    responses.get_match_history_by_name = { games: { games: [] } }
    responses.get_user_tag_by_name = defaultUserTag()
    responses.get_win_rate_by_name_mode = { wins: 0, losses: 0, winRate: 0 }
    responses.get_lp_history = []
    const h = start()
    await flushPromises()
    for (const block of [h.days, h.summary, h.pool, h.lanes, h.solo.trend])
      expect(block.value).toMatchObject({ status: 'empty', data: null })
    responses.get_match_history_by_name = { games: { games: [game(1, { gameDuration: 100 })] } }
    h.history.value.retry()
    await flushPromises()
    expect(h.rows.value.status).toBe('success')
    for (const block of [h.summary, h.ratings, h.average, h.solo.rate])
      expect(block.value.status).toBe('empty')
  })
  it('段位失败不冒充无段位，其他请求挂起不阻塞列表，单独重试', async () => {
    const pending = new Promise(() => {})
    responses.get_game_modes = pending
    responses.get_summoner_by_name = pending
    responses.get_asset_details = pending
    ipc.mockImplementation(async (cmd: string, args) => {
      if (
        cmd === 'get_rank_by_name' ||
        cmd === 'infer_positions' ||
        args?.queueType === 'RANKED_FLEX_SR'
      )
        throw Error('模拟失败')
      return responses[cmd]
    })
    const h = start()
    await flushPromises()
    expect(h.solo.tier.value).toMatchObject({ status: 'error', message: '没取到', data: null })
    expect(h.lanes.value.status).toBe('error')
    expect(h.flex.lp.value.status).toBe('error')
    for (const block of [h.modes, h.summoner, h.items]) expect(block.value.status).toBe('loading')
    for (const block of [h.rows, h.solo.lp, h.average, h.pool])
      expect(block.value.status).toBe('success')
    ipc.mockImplementation(async (cmd: string) => responses[cmd])
    h.solo.tier.value.retry()
    responses.get_asset_details = [{ id: 71, name: '样本装备' }]
    h.items.value.retry()
    await flushPromises()
    expect(h.solo.tier.value.data?.text).toBe('无段位')
    expect(h.items.value.status).toBe('success')
    expect(h.spells.value.status).toBe('loading')
    expect(h.lanes.value.status).toBe('error')
  })
  it('战绩失败时仍能读 LP，派生区块可重试上游', async () => {
    ipc.mockImplementation(async (cmd: string) => {
      if (cmd === 'get_match_history_by_name') throw Error()
      return responses[cmd]
    })
    const h = start()
    await flushPromises()
    expect(h.days.value.status).toBe('error')
    expect(h.lanes.value.status).toBe('error')
    expect(h.solo.trend.value.status).toBe('success')
    ipc.mockImplementation(async (cmd: string) => responses[cmd])
    h.lanes.value.retry()
    await flushPromises()
    expect(h.lanes.value.status).toBe('success')
  })
  it('切换玩家清空本人数据，旧玩家的迟到战绩不覆盖新列表', async () => {
    let finish!: (value: unknown) => void
    responses.get_match_history_by_name = new Promise(resolve => {
      finish = resolve
    })
    const h = start()
    await flushPromises()
    expect(h.days.value.status).toBe('loading')
    expect(h.solo.mmr.value.status).toBe('success')
    responses.get_match_history_by_name = { games: { games: [game(2)] } }
    responses.get_summoner_by_name = { puuid: 'other-sample' }
    query.value = { name: '样本甲#A' }
    await flushPromises()
    finish({ games: { games: [game(1)] } })
    await flushPromises()
    expect(h.history.value.data?.[0].gameId).toBe(2)
    expect(h.solo.mmr.value.status).toBe('empty')
    expect(h.solo.lp.value.status).toBe('empty')
    expect(h.days.value.data?.[0].soloLp).toBeNull()
  })
  it('标签失败不影响评分和胜率，好友与对手独立判断空态', async () => {
    ipc.mockImplementation(async (cmd: string) => {
      if (cmd === 'get_user_tag_by_name') throw Error('模拟失败')
      return responses[cmd]
    })
    const h = start()
    await flushPromises()
    expect(h.average.value.status).toBe('error')
    expect(h.rivals.value.status).toBe('error')
    expect(h.ratings.value.status).toBe('success')
    expect(h.flex.rate.value.status).toBe('success')
    const tag = defaultUserTag()
    responses.get_user_tag_by_name = {
      ...tag,
      recentData: {
        ...tag.recentData,
        friendAndDispute: {
          friendsSummoner: [{ wins: 3, losses: 2, Summoner: login.value, OneGamePlayer: [] }],
          disputeSummoner: []
        }
      }
    }
    ipc.mockImplementation(async (cmd: string) => responses[cmd])
    h.friends.value.retry()
    await flushPromises()
    expect(h.friends.value.data?.[0].wins).toBe(3)
    expect(h.rivals.value.status).toBe('empty')
    expect(h.average.value.status).toBe('empty')
  })
  it('切换到跨区时丢弃旧响应并清空本人 LP', async () => {
    let finish!: (value: string) => void
    responses.get_platform_name_by_name = new Promise(resolve => {
      finish = resolve
    })
    responses.get_sgp_regions = [{ value: 'TEST', label: '跨区样本' }]
    responses.get_sgp_match_history_by_name = { games: { games: [] } }
    const h = start()
    await flushPromises()
    query.value = { name: '样本#B', region: 'TEST' }
    await flushPromises()
    finish('过期')
    await flushPromises()
    expect(h.platform.value.data).toBe('跨区样本')
    expect(h.solo.lp.value.status).toBe('empty')
    expect(h.solo.mmr.value.status).toBe('empty')
    expect(h.history.value.status).toBe('empty')
  })
  it('配置读失败后按默认模式请求一次标签', async () => {
    ipc.mockImplementation(async (cmd: string) => {
      if (cmd === 'get_config') throw Error('模拟失败')
      return responses[cmd]
    })
    const h = start()
    await flushPromises()
    expect(h.tag.value.status).toBe('success')
    expect(ipc.mock.calls.filter(([cmd]) => cmd === 'get_user_tag_by_name')).toEqual([
      ['get_user_tag_by_name', { name: query.value.name, mode: 0 }]
    ])
  })
  it('战绩窗口不同步时不再扣除后端已排除的重开', async () => {
    responses.get_match_history_by_name = { games: { games: [game(1, { gameDuration: 100 })] } }
    const h = start()
    await flushPromises()
    expect(h.average.value.data).toMatchObject({ wins: 1, losses: 0, rate: 100 })
    expect(h.solo.rate.value.data).toEqual(responses.get_win_rate_by_name_mode)
  })
  it('同名同区再次导航不重拉大区和战绩', async () => {
    start()
    await flushPromises()
    query.value = { ...query.value }
    await flushPromises()
    for (const command of ['get_platform_name_by_name', 'get_match_history_by_name'])
      expect(ipc.mock.calls.filter(([cmd]) => cmd === command)).toHaveLength(1)
  })
  it('对手胜负按我的视角重新计算且保留原始标签', async () => {
    const rival = { wins: 2, losses: 1, winRate: 66, Summoner: login.value, OneGamePlayer: [] }
    responses.get_user_tag_by_name = {
      recentData: { friendAndDispute: { disputeSummoner: [rival] } }
    }
    const h = start()
    await flushPromises()
    expect(h.rivals.value.data?.[0]).toMatchObject({ myWins: 1, myLosses: 2, myWinRate: 33 })
    expect(h.tag.value.data?.recentData.friendAndDispute.disputeSummoner[0].wins).toBe(2)
  })
  it('对手同场只算对面有效局，斗魂双方都输时取本人结果', async () => {
    const arena = game(1, { gameMode: 'CHERRY' })
    arena.participants[0].stats.win = false
    responses.get_match_history_by_name = {
      games: { games: [arena, game(2, { gameDuration: 100 }), game(3)] }
    }
    const rival = {
      wins: 0,
      losses: 2,
      OneGamePlayer: [
        { gameId: 1, isMyTeam: false, win: false },
        { gameId: 2, isMyTeam: false, win: false },
        { gameId: 3, isMyTeam: true, win: true }
      ]
    }
    responses.get_user_tag_by_name = {
      recentData: { friendAndDispute: { disputeSummoner: [rival] } }
    }
    const h = start()
    await flushPromises()
    expect(h.rivals.value.data?.[0]).toMatchObject({ myWins: 0, myLosses: 1, myWinRate: 0 })
  })
  it('平均模式和列表筛选分别恢复、保存和复位', async () => {
    const saved: Record<string, number> = {
      'settings.user.selectMode': 420,
      'settings.user.homeQueue': 440,
      'settings.user.homeChampion': 91
    }
    ipc.mockImplementation(async (cmd: string, args) => {
      if (cmd === 'get_config') return { value: saved[args.key] }
      if (cmd === 'put_config') saved[args.key] = args.value.value
      return responses[cmd]
    })
    const h = start()
    await flushPromises()
    expect(ipc.mock.calls.filter(([cmd]) => cmd === 'get_user_tag_by_name')).toEqual([
      ['get_user_tag_by_name', { name: query.value.name, mode: 420 }]
    ])
    expect([h.mode.value, h.queue.value, h.champion.value]).toEqual([420, 440, 91])
    expect(h.days.value.status).toBe('empty')
    expect(h.summary.value.status).toBe('success')
    h.mode.value = 450
    h.resetFilters()
    await flushPromises()
    expect(Object.values(saved)).toEqual([450, 0, -1])
    expect(h.days.value.status).toBe('success')
    expect(ipc).toHaveBeenCalledWith('get_user_tag_by_name', { name: '演示#TEST', mode: 450 })
  })
})
