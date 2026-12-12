import { beforeEach, describe, expect, it, vi } from 'vitest'
import { shallowRef, nextTick } from 'vue'
import { flushPromises } from '@vue/test-utils'
import { invoke } from '@tauri-apps/api/core'
import type { Game } from '@renderer/types/domain/match'
import { useReviewModel } from './useReviewModel'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const fetchReview = vi.mocked(invoke)
const game = { gameId: 123, gameDuration: 1800, mapId: 11 } as Game
const response = { model: { hasTimeline: true }, status: 'ok' }

describe('useReviewModel', () => {
  beforeEach(() => {
    fetchReview.mockReset()
  })
  it('等待完整模型，保留时间线状态', async () => {
    fetchReview.mockResolvedValue(response)
    const result = useReviewModel(game)
    expect(result.timelinePending.value).toBe(true)
    expect(fetchReview).toHaveBeenCalledWith('get_match_review', { game })
    await flushPromises()
    expect(result.model.value).toEqual(response.model)
    expect(result.timelineStatus.value).toBe('ok')
    expect(result.timelinePending.value).toBe(false)
  })
  it.each(['unavailable', 'disabled'])('无时间线仍显示评分：%s', async status => {
    fetchReview.mockResolvedValue({ model: { hasTimeline: false }, status })
    const result = useReviewModel(game)
    await flushPromises()
    expect(result.model.value?.hasTimeline).toBe(false)
    expect(result.timelineStatus.value).toBe(status)
  })
  it('重开局不装配', () => {
    expect(useReviewModel({ ...game, gameDuration: 200 }).isRemake.value).toBe(true)
    expect(fetchReview).not.toHaveBeenCalled()
  })
  it('换局后忽略旧响应', async () => {
    let finish!: (value: unknown) => void
    fetchReview.mockImplementationOnce(
      () =>
        new Promise(resolve => {
          finish = resolve
        })
    )
    const current = shallowRef(game)
    const result = useReviewModel(current)
    fetchReview.mockResolvedValue({ model: { hasTimeline: false }, status: 'disabled' })
    current.value = { ...game, gameId: 999 }
    await nextTick()
    finish(response)
    await flushPromises()
    expect(result.model.value?.hasTimeline).toBe(false)
    expect(result.timelineStatus.value).toBe('disabled')
  })
  it('同局换区或切换查询玩家时重新装配', async () => {
    fetchReview.mockResolvedValue(response)
    const current = shallowRef(game)
    useReviewModel(current)
    current.value = { ...game, platformId: 'region-b' }
    await nextTick()
    current.value = {
      ...current.value,
      participantIdentities: [{ player: { puuid: 'other' } }]
    } as Game
    await flushPromises()
    expect(fetchReview).toHaveBeenCalledTimes(3)
  })
  it('失败后可以重新加载', async () => {
    fetchReview.mockRejectedValueOnce(new Error()).mockResolvedValue(response)
    const result = useReviewModel(game)
    await flushPromises()
    expect(result.failed.value).toBe(true)
    expect(result.model.value).toBeNull()
    await result.reload()
    expect(result.failed.value).toBe(false)
    expect(result.model.value).toEqual(response.model)
  })
})
