import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import type { QuickScore } from '@renderer/types/domain/match'
import { gameB } from '../review/__tests__/fixtureModels'
import RecordStats from '../RecordStats.vue'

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
  return mount(RecordStats, {
    props: { game },
    global: { stubs: { Tooltip: { template: '<div><slot name="trigger"/><slot/></div>' } } }
  })
}

describe('战绩卡简评', () => {
  it('按被查玩家 ID 展示简评、伤转与真实基准', () => {
    const wrapper = render({
      rating: 9.41,
      label: '碾压',
      award: 'MVP',
      summary: '占全队 26.0% 的经济，打出了 48.0% 的英雄伤害。',
      comparison: { baseline: 192.3, relative: 48.94, band: 'high', laned: true }
    })
    expect(wrapper.get('.rating').text()).toBe('9.4碾压')
    expect(wrapper.get('.conversion .high').text()).toBe('286%')
    expect(wrapper.get('.metric').text()).toContain('48%')
    expect((wrapper.get('.metric').element as HTMLElement).style.getPropertyValue('--share')).toBe(
      '48%'
    )
    expect(wrapper.get('.review-tip').text()).toContain('占全队 26.0%')
    expect(wrapper.get('.review-tip').text()).toContain('同英雄同位置基准 192.3% · 高 48.9%')
  })
  it('没有英雄基准时不标红或标绿', () => {
    const wrapper = render({ rating: 4.2, label: '正常', award: '' })
    expect(wrapper.get('.conversion').text()).toContain('286%')
    expect(wrapper.find('.high, .low').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('基准')
  })
  it('重开不展示简评和伤转', () => {
    const wrapper = render(undefined, 299)
    expect(wrapper.get('.remake').text()).toContain('不评分')
    expect(wrapper.find('.conversion').exists()).toBe(false)
  })
  it('无评分时只突出伤转，缺分原因留在浮窗，不冒用其他玩家的评分', () => {
    const wrapper = render()
    expect(wrapper.get('.unscored').text()).toBe('伤转286%')
    expect(wrapper.find('.rating').exists()).toBe(false)
    expect(wrapper.get('.review-tip').text()).toContain('本局暂无评分数据')
  })
  it('零金币时不显示 0% 伤转', () => {
    const wrapper = render(undefined, 300, 0)
    expect(wrapper.get('.unscored b').text()).toBe('—')
  })
})
