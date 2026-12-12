<template>
  <div class="record-stats">
    <n-tooltip v-for="row in rows" :key="row.name" placement="top">
      <template #trigger>
        <div class="metric font-number" :aria-label="row.name">
          <n-icon :size="13" :color="row.color"><component :is="row.icon" /></n-icon>
          <span>{{ formatCompactNumber(row.value) }}</span>
          <span class="share">{{ hasDetail && row.share != null ? `${row.share}%` : '—' }}</span>
        </div>
      </template>
      {{ row.name }} · {{ row.value?.toLocaleString() ?? '—'
      }}<template v-if="hasDetail && row.share != null">，占全队 {{ row.share }}%</template>
    </n-tooltip>
    <div v-if="remake" class="review remake">重开<br />不评分</div>
    <n-tooltip v-else placement="left" :max-width="256">
      <template #trigger>
        <div class="review">
          <div
            v-if="quick"
            class="rating"
            :class="{ great: quick.rating >= 8, good: quick.rating >= 7 && quick.rating < 8 }"
          >
            <b class="font-number">{{ quick.rating.toFixed(1) }}</b
            ><span>{{ quick.label }}</span>
          </div>
          <div v-else class="unavailable">暂无评分</div>
          <div class="conversion">
            伤转<b class="font-number" :class="comparison?.band">{{ conversion }}</b>
          </div>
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
  grid-template-columns: 1fr 67px;
  grid-template-rows: repeat(3, 18px);
  column-gap: 6px;
  align-items: center;
  padding: var(--space-4) var(--space-6);
  background: var(--surface-sunken);
  border: 1px solid var(--sunken-border);
  border-radius: var(--radius-md);
  white-space: nowrap;
  font-size: var(--font-size-xs);
  color: var(--text-secondary);
}
.metric {
  grid-column: 1;
  display: grid;
  grid-template-columns: 13px 1fr 31px;
  align-items: center;
  text-align: right;
  color: var(--text-primary);
  font-size: var(--font-size-sm);
  font-weight: 500;
  letter-spacing: 0;
}
.share {
  color: var(--text-secondary);
  font-size: var(--font-size-xs);
}
.review {
  grid-column: 2;
  grid-row: 1 / 4;
  border-left: 1px solid var(--border-subtle);
  padding-left: 6px;
  line-height: 1.3;
}
.rating,
.conversion {
  display: flex;
  justify-content: space-between;
  align-items: baseline;
}
.rating,
.conversion b {
  color: var(--text-primary);
}
.rating {
  font-weight: 600;
}
.rating b {
  font-size: var(--font-size-xl);
  letter-spacing: 0;
}
.conversion {
  margin-top: 4px;
}
.conversion b {
  font-size: var(--font-size-base);
  font-weight: 500;
  letter-spacing: 0;
}
.rating.great {
  color: var(--accent-gold);
}
.rating.good,
.conversion .high {
  color: var(--semantic-win-bright);
}
.conversion .low {
  color: var(--semantic-loss-bright);
}
.remake,
.unavailable {
  text-align: center;
  line-height: 1.6;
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
