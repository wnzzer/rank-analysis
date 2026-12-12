<template>
  <div class="record-stats">
    <div class="metrics">
      <n-tooltip v-for="row in rows" :key="row.name" placement="top">
        <template #trigger>
          <div
            class="metric font-number"
            :aria-label="row.name"
            :style="{ '--tone': row.color, '--share': shareWidth(row.share) }"
          >
            <n-icon :size="12" :color="row.color"><component :is="row.icon" /></n-icon>
            <span class="value">{{ formatCompactNumber(row.value) }}</span>
            <span class="share">{{ hasDetail && row.share != null ? `${row.share}%` : '—' }}</span>
          </div>
        </template>
        {{ row.name }} · {{ row.value?.toLocaleString() ?? '—'
        }}<template v-if="hasDetail && row.share != null">，占全队 {{ row.share }}%</template>
      </n-tooltip>
    </div>
    <div v-if="remake" class="review remake">
      <b>重开</b>
      <span>不评分</span>
    </div>
    <n-tooltip v-else placement="left" :max-width="256">
      <template #trigger>
        <div
          class="review"
          :class="[
            quick ? 'scored' : 'unscored',
            quick && quick.rating >= 8 && 'great',
            quick && quick.rating >= 7 && quick.rating < 8 && 'good'
          ]"
        >
          <template v-if="quick">
            <div class="rating">
              <b class="font-number">{{ quick.rating.toFixed(1) }}</b>
              <span>{{ quick.label }}</span>
            </div>
            <div class="conversion">
              <span class="caption">伤转</span>
              <b class="font-number" :class="comparison?.band">{{ conversion }}</b>
            </div>
          </template>
          <template v-else>
            <span class="caption">伤转</span>
            <b class="hero font-number">{{ conversion }}</b>
          </template>
        </div>
      </template>
      <div class="review-tip">
        <strong v-if="quick">终局简评 · {{ quick.label }} {{ quick.rating.toFixed(1) }} 分</strong>
        <span v-if="quick?.summary">{{ quick.summary }}</span>
        <span v-if="!quick">{{
          hasDetail ? '本局暂无评分数据' : '缺少完整对局数据，暂不评分'
        }}</span>
        <span>伤转 {{ conversion }} · 对英雄伤害 ÷ 获得金币</span>
        <span v-if="comparison"
          >同英雄{{ comparison.laned ? '同位置' : '' }}基准 {{ comparison.baseline.toFixed(1) }}% ·
          {{ relative }}</span
        >
        <span v-if="quick" class="explain">终局表现百分位 ÷ 10，复盘加入时间线后可能变化。</span>
      </div>
    </n-tooltip>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { NIcon, NTooltip } from 'naive-ui'
import { FlameOutline, HeartOutline, ShieldOutline } from '@vicons/ionicons5'
import { REMAKE_MAX_SECONDS } from '@renderer/services/ai/matchDetail'
import type { Game } from '@renderer/types/domain/match'
import { formatCompactNumber, formatDamageConversion } from '@renderer/utils/format'

const props = defineProps<{ game: Game }>()
const player = computed(() => props.game.participants[0])
const hasDetail = computed(() => !!props.game.gameDetail?.participants?.length)
const remake = computed(() => props.game.gameDuration < REMAKE_MAX_SECONDS)
const quick = computed(() => props.game.quickScores?.[player.value.participantId])
const conversion = computed(() =>
  formatDamageConversion(
    player.value.stats.totalDamageDealtToChampions,
    player.value.stats.goldEarned
  )
)
const comparison = computed(() => (conversion.value === '—' ? undefined : quick.value?.comparison))
const relative = computed(() => {
  const delta = comparison.value?.relative ?? 0
  if (Math.abs(delta) < 0.05) return '持平'
  return `${delta > 0 ? '高' : '低'} ${Math.abs(delta).toFixed(1)}%`
})
function shareWidth(share?: number | null): string {
  if (!hasDetail.value || share == null) return '0%'
  return `${Math.min(100, Math.max(0, share))}%`
}
const rows = computed(() => {
  const stats = player.value.stats
  return [
    {
      name: '对英雄伤害',
      icon: FlameOutline,
      color: 'var(--accent-gold)',
      value: stats.totalDamageDealtToChampions,
      share: stats.damageDealtToChampionsRate
    },
    {
      name: '承受伤害',
      icon: ShieldOutline,
      color: 'var(--accent-blue)',
      value: stats.totalDamageTaken,
      share: stats.damageTakenRate
    },
    {
      name: '治疗量',
      icon: HeartOutline,
      color: 'var(--semantic-win-bright)',
      value: stats.totalHeal,
      share: stats.healRate
    }
  ]
})
</script>

<style scoped>
.record-stats {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 70px;
  column-gap: 6px;
  align-items: stretch;
  padding: 4px;
  background: var(--surface-sunken);
  border: 1px solid var(--sunken-border);
  border-radius: var(--radius-md);
  white-space: nowrap;
  font-size: var(--font-size-xs);
  color: var(--text-secondary);
}
.metrics {
  display: grid;
  grid-template-rows: repeat(3, 18px);
  align-items: center;
  padding-left: 2px;
}
.metric {
  position: relative;
  display: grid;
  grid-template-columns: 14px 1fr 32px;
  align-items: center;
  height: 100%;
  line-height: 1.1;
  box-sizing: border-box;
  padding-bottom: 2px;
  text-align: right;
  color: var(--text-primary);
  font-size: var(--font-size-sm);
  font-weight: 500;
  letter-spacing: 0;
}
.metric::before,
.metric::after {
  content: '';
  position: absolute;
  left: 0;
  right: 0;
  bottom: 0;
  height: 2px;
  border-radius: 1px;
}
.metric::before {
  background: var(--border-subtle);
  opacity: 0.6;
}
.metric::after {
  right: auto;
  width: var(--share);
  background: var(--tone);
  opacity: 0.85;
}
.share {
  color: var(--text-secondary);
  font-size: var(--font-size-xs);
}

.review {
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 2px;
  padding: 3px 5px;
  border-radius: var(--radius-sm);
  background: color-mix(in srgb, var(--text-primary) 5%, transparent);
  line-height: 1.2;
  cursor: default;
}
.review.great {
  background: color-mix(in srgb, var(--accent-gold) 14%, transparent);
}
.review.good {
  background: color-mix(in srgb, var(--semantic-win-bright) 12%, transparent);
}
.rating {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  color: var(--text-primary);
}
.rating b {
  font-size: var(--font-size-xl);
  font-weight: 700;
  letter-spacing: 0;
  line-height: 1;
}
.rating span {
  font-size: var(--font-size-xs);
  font-weight: 600;
}
.review.great .rating {
  color: var(--accent-gold);
}
.review.good .rating {
  color: var(--semantic-win-bright);
}
.conversion {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
}
.conversion b {
  color: var(--text-primary);
  font-size: var(--font-size-sm);
  font-weight: 600;
  letter-spacing: 0;
}
.caption {
  color: var(--text-secondary);
  font-size: var(--font-size-xs);
}
.unscored {
  align-items: center;
  gap: 3px;
  text-align: center;
}
.hero {
  color: var(--text-primary);
  font-size: var(--font-size-xl);
  font-weight: 700;
  letter-spacing: 0;
  line-height: 1.1;
}
.conversion .high {
  color: var(--semantic-win-bright);
}
.conversion .low {
  color: var(--semantic-loss-bright);
}
.remake {
  align-items: center;
  gap: 1px;
  text-align: center;
  background: transparent;
  border: 1px dashed var(--border-subtle);
}
.remake b {
  color: var(--text-primary);
  font-size: var(--font-size-base);
}
.remake span {
  font-size: var(--font-size-2xs);
}
.review-tip {
  display: grid;
  gap: 4px;
  font-size: var(--font-size-sm);
  line-height: 1.6;
}
.explain {
  opacity: 0.75;
}
</style>
