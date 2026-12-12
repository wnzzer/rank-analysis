import { describe, it, expect, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { modelPicks } from '@renderer/services/matchLabel'
import { modelB } from '@renderer/components/record/review/__tests__/fixtureModels'
import { findDisputes, rebuttalBasis, requestRebuttal, shouldRebut } from '../rebuttal'
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const model = modelB({ timeline: true })
const players = Object.values(model.players).sort((a, b) => a.participantId - b.participantId)
const picks = modelPicks(players)
/** 一个既不是模型最关键、也不是模型最犯罪的人 */
const other = players.find(
  p => p.participantId !== picks.keyPid && p.participantId !== picks.blamePid
)!

describe('findDisputes', () => {
  it('should report no dispute when the player agrees with the model', () => {
    expect(findDisputes({ keyPid: picks.keyPid, blamePid: picks.blamePid }, players)).toEqual([])
  })

  it('should report only the rows that differ', () => {
    const d = findDisputes({ keyPid: picks.keyPid, blamePid: other.participantId }, players)

    expect(d).toHaveLength(1)
    expect(d[0].kind).toBe('blame')
    expect(d[0].mine.participantId).toBe(other.participantId)
    expect(d[0].model.participantId).toBe(picks.blamePid)
  })

  it('should report both rows when both differ', () => {
    const d = findDisputes({ keyPid: other.participantId, blamePid: other.participantId }, players)

    expect(d.map(x => x.kind)).toEqual(['key', 'blame'])
  })

  it('should ignore rows the player skipped', () => {
    expect(findDisputes({ keyPid: null, blamePid: picks.blamePid }, players)).toEqual([])
    expect(findDisputes({ keyPid: null, blamePid: null }, players)).toEqual([])
  })
})

describe('shouldRebut', () => {
  const disputes = findDisputes({ keyPid: other.participantId, blamePid: null }, players)

  it('should require a dispute', () => {
    expect(shouldRebut([], '他一直单带不参团')).toBe(false)
  })

  it('should require a reason of at least four characters', () => {
    expect(shouldRebut(disputes, '')).toBe(false)
    expect(shouldRebut(disputes, '  菜  ')).toBe(false)
    expect(shouldRebut(disputes, '他送了')).toBe(false)
    expect(shouldRebut(disputes, '他一直送')).toBe(true)
  })
})

describe('rebuttalBasis', () => {
  it('should change with the picks or the reason, and ignore surrounding whitespace', () => {
    const a = rebuttalBasis({ keyPid: 1, blamePid: 6 }, '他一直单带')

    expect(rebuttalBasis({ keyPid: 1, blamePid: 6 }, '  他一直单带 ')).toBe(a)
    expect(rebuttalBasis({ keyPid: 2, blamePid: 6 }, '他一直单带')).not.toBe(a)
    expect(rebuttalBasis({ keyPid: 1, blamePid: null }, '他一直单带')).not.toBe(a)
    expect(rebuttalBasis({ keyPid: 1, blamePid: 6 }, '他一直送')).not.toBe(a)
  })
})

it('只发送复盘标识和选择，不回传整份玩家数据', async () => {
  const mine = { ...other, reviewId: 'view' }
  await requestRebuttal([{ kind: 'key', mine, model: players[0] }], 42, '对线打得好', 'request')
  expect(invoke).toHaveBeenCalledWith('request_label_rebuttal', {
    reviewId: 'view',
    gameId: 42,
    note: '对线打得好',
    requestId: 'request',
    disputes: [{ kind: 'key', minePid: mine.participantId }]
  })
})
