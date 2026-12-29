import { DOMWrapper, enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { h, nextTick } from 'vue'
import { TipArea } from '@renderer/ui/tip'
import type { QuickScore, TeamStanding } from '@renderer/types/domain/match'
import { gameB } from '../review/__tests__/fixtureModels'
import RecordStats from '../RecordStats.vue'

const standing = (patch: Partial<TeamStanding> = {}): TeamStanding => ({
  size: 5,
  damage: 1,
  gold: 3,
  participation: 2,
  taken: 5,
  heal: 4,
  vision: 2,
  highlight: 'participation',
  ...patch
})

function render(score?: QuickScore, duration = 1800, gold = 14420) {
  const game = gameB({ gameDuration: duration })
  const player = game.participants[0]
  game.participants = [
    {
      ...player,
      participantId: 7,
      stats: {
        ...player.stats,
        goldEarned: gold,
        totalDamageDealtToChampions: 41300,
        damageDealtToChampionsRate: 48
      }
    }
  ]
  game.quickScores = { 1: { rating: 1, label: '被爆', award: '' } }
  if (score) game.quickScores[7] = score
  return mount(TipArea, {
    slots: { default: () => h(RecordStats, { game }) },
    attachTo: document.body
  })
}
/** 悬停统计区，返回共用气泡里的说明 */
async function hover(wrapper: ReturnType<typeof render>) {
  vi.useFakeTimers()
  await wrapper.get('.record-stats').trigger('mouseover')
  await vi.advanceTimersByTimeAsync(100)
  await nextTick()
  return new DOMWrapper(document.body).get('.ui-tip .review-tip')
}
const places = (wrapper: ReturnType<typeof render>) =>
  wrapper.findAll('.place').map(place => place.text())

enableAutoUnmount(afterEach)

describe('战绩卡统计区', () => {
  afterEach(() => {
    vi.useRealTimers()
    document.body.innerHTML = ''
  })
  it('按被查玩家 ID 展示简评、伤转与真实基准', async () => {
    const wrapper = render({
      rating: 9.41,
      label: '碾压',
      award: 'MVP',
      summary: '占全队 26.0% 的经济，打出了 48.0% 的英雄伤害。',
      comparison: { baseline: 192.3, relative: 48.94, band: 'high', laned: true },
      standing: standing()
    })
    expect(wrapper.get('.rating').text()).toBe('9.4碾压')
    expect(wrapper.get('.rating').classes()).toContain('great')
    expect(wrapper.get('.conversion .high').text()).toBe('286%')
    const tip = await hover(wrapper)
    expect(tip.text()).toContain('占全队 26.0%')
    expect(tip.text()).toContain('同英雄同位置基准 192.3% · 高 48.9%')
  })
  it('下排显示输出、经济的队内名次，第 1 与垫底分别着色', () => {
    const wrapper = render({
      rating: 6,
      label: '正常',
      award: '',
      standing: standing({ gold: 5 })
    })
    expect(places(wrapper)).toEqual(['输出第 1', '经济第 5', '参团第 2'])
    expect(wrapper.findAll('.place b').map(rank => rank.classes().join())).toEqual([
      'font-number,first',
      'font-number,last',
      'font-number'
    ])
  })
  it('第三格跟随后端挑选的指标', () => {
    const third = (patch: Partial<TeamStanding>) =>
      places(render({ rating: 6, label: '正常', award: '', standing: standing(patch) }))[2]
    expect(third({ highlight: 'taken', taken: 1 })).toBe('承伤第 1')
    expect(third({ highlight: 'heal', heal: 1 })).toBe('治疗第 1')
    expect(third({ highlight: 'vision', vision: 1 })).toBe('视野第 1')
    // 视野名次缺失或指标名未知时回到参团，不显示 undefined
    expect(third({ highlight: 'vision', vision: undefined })).toBe('参团第 2')
    expect(third({ highlight: 'cs' as TeamStanding['highlight'] })).toBe('参团第 2')
  })
  it('没有队内名次时退回输出与经济总量', async () => {
    const wrapper = render({ rating: 4.2, label: '正常', award: '' })
    expect(places(wrapper)).toEqual(['输出41.3k', '经济14.4k'])
    expect((await hover(wrapper)).text()).not.toContain('名次为队内排名')
  })
  it('没有英雄基准时不标红或标绿', async () => {
    const wrapper = render({ rating: 4.2, label: '正常', award: '' })
    expect(wrapper.get('.conversion').text()).toContain('286%')
    expect(wrapper.find('.high, .low').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('基准')
    expect((await hover(wrapper)).text()).not.toContain('基准')
  })
  it('重开不展示简评和伤转', () => {
    const wrapper = render(undefined, 299)
    expect(wrapper.get('.remake').text()).toContain('不评分')
    expect(wrapper.find('.conversion').exists()).toBe(false)
  })
  it('无评分时保留伤转，缺分原因留在浮窗，不冒用其他玩家的评分', async () => {
    const wrapper = render()
    expect(wrapper.get('.conversion').text()).toBe('伤转286%')
    expect(wrapper.find('.rating').exists()).toBe(false)
    expect((await hover(wrapper)).text()).toContain('本局暂无评分数据')
  })
  it('零金币时不显示 0% 伤转', () => {
    const wrapper = render(undefined, 300, 0)
    expect(wrapper.get('.conversion b').text()).toBe('—')
  })
})
