import { describe, it, expect } from 'vitest'
import { modelB } from '@renderer/components/record/review/__tests__/fixtureModels'
import {
  angleCount,
  buildShareCard,
  factsForTone,
  LABEL_COPY,
  MAX_ANGLES,
  pickAngle,
  type ShareFact
} from '../shareFacts'
describe('口吻与角度', () => {
  const facts: ShareFact[] = [
    { kind: 'traded', headline: 'T', detail: null, score: 4, polarity: 'good' },
    { kind: 'blame', headline: 'B', detail: null, score: 3, polarity: 'good' },
    { kind: 'contrast', headline: 'C', detail: null, score: 2.5, polarity: 'bad' },
    { kind: 'standout', headline: 'S', detail: null, score: 2, polarity: 'good' },
    { kind: 'rank', headline: 'R', detail: null, score: 1.5, polarity: 'good' }
  ]

  it('自嘲只要负面，其余口吻只要正面', () => {
    expect(factsForTone(facts, 'roast').map(f => f.headline)).toEqual(['C'])
    for (const tone of ['brag', 'vindicate', 'neutral'] as const)
      expect(factsForTone(facts, tone).map(f => f.headline)).toEqual(['T', 'B', 'S', 'R'])
  })

  it('角度在前 MAX_ANGLES 条里轮换，支撑取其余最高的两条', () => {
    const good = factsForTone(facts, 'brag')
    expect(angleCount(good)).toBe(MAX_ANGLES)
    expect(pickAngle(good, 0)).toMatchObject({ headline: { headline: 'T' } })
    expect(pickAngle(good, 0).support.map(f => f.headline)).toEqual(['B', 'S'])
    expect(pickAngle(good, 1).headline!.headline).toBe('B')
    expect(pickAngle(good, 1).support.map(f => f.headline)).toEqual(['T', 'S'])
    expect(pickAngle(good, MAX_ANGLES).headline!.headline).toBe('T')
    expect(pickAngle([], 2)).toEqual({ headline: null, support: [] })
  })

  it('入口分级：被连累 / Carry / 尽力直接展开，犯罪 / 缚地灵只给自嘲入口', () => {
    expect(LABEL_COPY['被连累'].tier).toBe('primary')
    expect(LABEL_COPY.Carry.tier).toBe('primary')
    expect(LABEL_COPY['尽力'].tier).toBe('primary')
    expect(LABEL_COPY['犯罪']).toMatchObject({ tier: 'opt-in', tone: 'roast' })
    expect(LABEL_COPY['缚地灵']).toMatchObject({ tier: 'opt-in', tone: 'roast' })
  })
})

describe('buildShareCard：回归局', () => {
  for (const [name, fx] of [
    ['ranked', true],
    ['notl', false]
  ] as const) {
    it(`局 ${name}：本人卡片字段齐全，事实与口吻一致，事实排序稳定`, () => {
      const model = modelB({ timeline: fx })
      const card = buildShareCard(model)!
      const me = Object.values(model.players).find(p => p.isMe)!
      expect(card).toMatchObject({ label: me.label, champion: me.champion, win: me.win })
      expect(card.copy).toBe(LABEL_COPY[me.label])
      const want = card.copy.tone === 'roast' ? 'bad' : 'good'
      expect(card.facts.every(f => f.polarity === want)).toBe(true)
      for (let i = 1; i < card.facts.length; i++)
        expect(card.facts[i - 1].score).toBeGreaterThanOrEqual(card.facts[i].score)
      expect(buildShareCard(modelB({ timeline: fx }))).toEqual(card)
    })
  }

  it('自嘲版：传 roast 只留负面事实', () => {
    const card = buildShareCard(modelB(), 'roast')!
    expect(card.facts.every(f => f.polarity === 'bad')).toBe(true)
  })

  it('找不到本人返回 null', () => {
    const model = modelB()
    const players = Object.fromEntries(
      Object.entries(model.players).map(([k, p]) => [k, { ...p, isMe: false }])
    )
    expect(buildShareCard({ ...model, players })).toBeNull()
  })
})
