import { describe, expect, it } from 'vitest'
import { formatDamageConversion } from './format'

describe('伤害转化率', () => {
  it('按对英雄伤害除以获得金币，允许超过 100%', () => {
    expect(formatDamageConversion(23780, 10000)).toBe('238%')
    expect(formatDamageConversion(0, 10000)).toBe('0%')
  })

  it('无效数据和零金币不显示为零伤转', () => {
    expect(formatDamageConversion(100, 0)).toBe('—')
    expect(formatDamageConversion(NaN, 100)).toBe('—')
    expect(formatDamageConversion(100, Infinity)).toBe('—')
  })
})
