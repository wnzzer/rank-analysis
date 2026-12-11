/**
 * extractPlayerInsight 的胜率与主位置口径：
 * - 无负场也按实际胜率计算
 * - 主位置未知时整个字段省略
 */
import { describe, it, expect } from 'vitest'
import { extractPlayerInsight } from '../player-insight'

const base = { summoner: { gameName: '合成甲' } }

describe('extractPlayerInsight 胜率', () => {
  it('5 胜 0 负 = 100', () => {
    const p = { ...base, userTag: { recentData: { selectWins: 5, selectLosses: 0 } } }
    expect(extractPlayerInsight(p, { detailed: false }).recentStats.winRate).toBe(100)
  })

  it('0 胜 4 负 = 0，无场次 = 0', () => {
    const p = { ...base, userTag: { recentData: { selectWins: 0, selectLosses: 4 } } }
    expect(extractPlayerInsight(p, { detailed: false }).recentStats.winRate).toBe(0)
    expect(extractPlayerInsight(base, { detailed: false }).recentStats.winRate).toBe(0)
  })
})

describe('extractPlayerInsight 主位置', () => {
  it('没有可信分路时不含 mainPosition 键', () => {
    const game = { participants: [{ championId: 1, stats: { kills: 1, deaths: 1, assists: 1 } }] }
    const p = { ...base, matchHistory: { games: { games: [game] } } }
    expect('mainPosition' in extractPlayerInsight(p, { detailed: false })).toBe(false)
    expect('mainPosition' in extractPlayerInsight(base, { detailed: false })).toBe(false)
  })
})
