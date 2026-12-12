import { ref, shallowRef, toValue, watch, type MaybeRefOrGetter } from 'vue'
import type { Game } from '@renderer/types/domain/match'
import { invoke } from '@tauri-apps/api/core'
import { REMAKE_MAX_SECONDS } from '@renderer/services/ai/matchDetail'
import type { ReviewModel } from '@renderer/services/ai/review/buildReviewModel'
import type { TimelineStatus } from '@renderer/services/ai/shared/timeline'

export function reviewIdentity(game: Game | null): string {
  const player = game?.participantIdentities?.[0]?.player
  return JSON.stringify([game?.platformId, game?.gameId, player?.puuid || player?.summonerId])
}

export function useReviewModel(game: MaybeRefOrGetter<Game | null>) {
  const model = shallowRef<ReviewModel | null>(null)
  /** 时间线还在拉取（图表区显示骨架） */
  const timelinePending = ref(false)
  /** 时间线状态：disabled 仅表示用户在设置里关了开关；地图不支持归为 unavailable */
  const timelineStatus = ref<TimelineStatus | null>(null)
  const isRemake = ref(false)
  /** 视图模型构建抛错（数据形状异常）；UI 显示失败提示 */
  const failed = ref(false)
  let token = 0

  async function load(): Promise<void> {
    const t = ++token
    const g = toValue(game)
    model.value = null
    timelineStatus.value = null
    timelinePending.value = false
    failed.value = false
    isRemake.value = !!g && g.gameDuration < REMAKE_MAX_SECONDS
    if (!g || isRemake.value) return

    timelinePending.value = true
    try {
      const response = await invoke<{ model: ReviewModel; status: TimelineStatus }>(
        'get_match_review',
        { game: g }
      )
      if (t !== token) return
      timelineStatus.value = response.status
      model.value = response.model
    } catch {
      if (t !== token) return
      failed.value = true
    } finally {
      if (t === token) timelinePending.value = false
    }
  }

  watch(
    () => reviewIdentity(toValue(game)),
    () => void load(),
    { immediate: true }
  )

  return { model, timelinePending, timelineStatus, isRemake, failed, reload: load }
}
