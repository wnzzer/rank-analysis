<template>
  <div v-if="remake" class="record-stats remake">重开 · 不评分</div>
  <n-tooltip v-else placement="left" :max-width="264">
    <template #trigger>
      <div class="record-stats">
        <div class="headline">
          <div v-if="quick" class="rating" :class="tier">
            <b class="wreath font-number">{{ quick.rating.toFixed(1) }}</b>
            <span>{{ quick.label }}</span>
          </div>
          <span v-else />
          <div class="conversion">
            <span class="caption">伤转</span>
            <b class="font-number" :class="comparison?.band">{{ conversion }}</b>
          </div>
        </div>
        <div class="places">
          <span v-for="place in places" :key="place.name" class="place">
            <span class="caption">{{ place.name }}</span>
            <b class="font-number" :class="place.tone">{{ place.text }}</b>
          </span>
        </div>
      </div>
    </template>
    <div class="review-tip">
      <strong v-if="quick">终局简评 · {{ quick.label }} {{ quick.rating.toFixed(1) }} 分</strong>
      <span v-if="quick?.summary">{{ quick.summary }}</span>
      <span v-if="!quick">{{ hasDetail ? '本局暂无评分数据' : '缺少完整对局数据，暂不评分' }}</span>
      <span>伤转 {{ conversion }} · 对英雄伤害 ÷ 获得金币</span>
      <span v-if="comparison"
        >同英雄{{ comparison.laned ? '同位置' : '' }}基准 {{ comparison.baseline.toFixed(1) }}% ·
        {{ relative }}</span
      >
      <span v-if="quick?.standing" class="explain"
        >名次为队内排名。第三格取参团、承伤、治疗、视野中名次最靠前的一项，完整数据见对局详情。</span
      >
      <span v-if="quick" class="explain">终局表现百分位 ÷ 10，复盘加入时间线后可能变化。</span>
    </div>
  </n-tooltip>
</template>

<script setup lang="ts">
/**
 * 战绩卡统计区
 *
 * 上排：终局简评（月桂评分 + 标签）与伤害转化率。
 * 下排：输出、经济的队内名次，外加一项由 Rust 挑出的本局最突出指标。
 * 名次与挑选规则都来自后端 `quickScores[].standing`，这里只负责展示。
 */
import { computed } from 'vue'
import { NTooltip } from 'naive-ui'
import { REMAKE_MAX_SECONDS } from '@renderer/services/ai/matchDetail'
import type { Game, TeamStanding } from '@renderer/types/domain/match'
import { formatCompactNumber, formatDamageConversion } from '@renderer/utils/format'

/** 第三格可展示的指标及其中文名，键与后端 `standing.highlight` 一致 */
const HIGHLIGHT_NAMES = {
  participation: '参团',
  taken: '承伤',
  heal: '治疗',
  vision: '视野'
} as const satisfies Partial<Record<keyof TeamStanding, string>>

const props = defineProps<{ game: Game }>()
const player = computed(() => props.game.participants[0])
const hasDetail = computed(() => !!props.game.gameDetail?.participants?.length)
const remake = computed(() => props.game.gameDuration < REMAKE_MAX_SECONDS)
const quick = computed(() => props.game.quickScores?.[player.value.participantId])
const tier = computed(() => {
  const rating = quick.value?.rating ?? 0
  return rating >= 8 ? 'great' : rating >= 7 ? 'good' : ''
})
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
/** 下排三格；没有队内名次（斗魂、缺评分）时退回输出与经济的总量 */
const places = computed(() => {
  const standing = quick.value?.standing
  const stats = player.value.stats
  if (!standing) {
    return [
      { name: '输出', text: formatCompactNumber(stats.totalDamageDealtToChampions), tone: '' },
      { name: '经济', text: formatCompactNumber(stats.goldEarned), tone: '' }
    ]
  }
  const place = (name: string, rank: number) => ({
    name,
    text: `第 ${rank}`,
    tone: rank === 1 ? 'first' : rank === standing.size ? 'last' : ''
  })
  // 指标名未知或该项没有名次时回到参团，标签与名次必须同时回退
  const picked = standing.highlight in HIGHLIGHT_NAMES ? standing.highlight : 'participation'
  const key = standing[picked] == null ? 'participation' : picked
  return [
    place('输出', standing.damage),
    place('经济', standing.gold),
    place(HIGHLIGHT_NAMES[key], standing[key] ?? standing.participation)
  ]
})
</script>

<style scoped>
/* 总高 64px，与骨架屏统计盒一致，数据到达时卡片不跳 */
.record-stats {
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 7px;
  height: 64px;
  box-sizing: border-box;
  padding: 0 2px;
  white-space: nowrap;
  font-size: var(--font-size-xs);
  line-height: 1.15;
  color: var(--text-primary);
  cursor: default;
}
.headline,
.places {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.places {
  align-items: baseline;
  padding-top: 7px;
  border-top: 1px solid var(--border-subtle);
}
.caption {
  color: var(--text-secondary);
}
.rating {
  display: flex;
  align-items: center;
  gap: 6px;
  font-weight: 600;
}
.rating.great {
  color: var(--accent-gold);
}
.rating.good {
  color: var(--semantic-win-bright);
}
/* 月桂：左右两片叶子跟随评分颜色 */
.wreath {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: var(--font-size-xl);
  font-weight: 700;
  line-height: 24px;
  letter-spacing: 0;
}
.wreath::before,
.wreath::after {
  content: '';
  width: 10px;
  height: 18px;
  background: currentColor;
  opacity: 0.7;
  clip-path: polygon(
    28% 0,
    42% 23%,
    25% 36%,
    58% 24%,
    46% 46%,
    32% 53%,
    73% 49%,
    57% 65%,
    46% 68%,
    100% 94%,
    94% 100%,
    40% 81%,
    9% 61%,
    34% 65%,
    4% 47%,
    0 29%,
    19% 42%,
    9% 20%
  );
}
.wreath::after {
  transform: scaleX(-1);
}
.conversion {
  display: flex;
  align-items: baseline;
  gap: 4px;
}
.conversion b {
  font-size: var(--font-size-xl);
  font-weight: 600;
  letter-spacing: 0;
  line-height: 24px;
}
.conversion .high {
  color: var(--semantic-win-bright);
}
.conversion .low {
  color: var(--semantic-loss-bright);
}
.place {
  display: inline-flex;
  align-items: baseline;
  gap: 3px;
}
.place b {
  font-size: var(--font-size-base);
  font-weight: 500;
  letter-spacing: 0;
}
.place .first {
  color: var(--accent-gold);
}
.place .last {
  color: var(--semantic-loss-bright);
}
.remake {
  align-items: center;
  color: var(--text-secondary);
  font-size: var(--font-size-sm);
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
