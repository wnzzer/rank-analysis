<template>
  <div v-if="review.remake" class="record-stats remake">重开 · 不评分</div>
  <n-tooltip v-else placement="left" :max-width="264">
    <template #trigger>
      <div class="record-stats">
        <div class="headline">
          <div v-if="review.quick" class="rating" :class="review.tier">
            <b class="wreath font-number">{{ review.quick.rating.toFixed(1) }}</b>
            <span>{{ review.quick.label }}</span>
          </div>
          <span v-else />
          <div class="conversion">
            <span class="caption">伤转</span>
            <b class="font-number" :class="review.comparison?.band">{{ review.conversion }}</b>
          </div>
        </div>
        <div class="places">
          <span v-for="place in review.places" :key="place.name" class="place">
            <span class="caption">{{ place.name }}</span>
            <b class="font-number" :class="place.tone">{{ place.text }}</b>
          </span>
        </div>
      </div>
    </template>
    <div class="review-tip">
      <strong v-if="review.title">{{ review.title }}</strong>
      <span v-for="line in review.details" :key="line">{{ line }}</span>
      <span v-for="line in review.explanations" :key="line" class="explain">{{ line }}</span>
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
import type { Game } from '@renderer/types/domain/match'
import { recordStats } from '@renderer/utils/recordStats'

const props = defineProps<{ game: Game }>()
const review = computed(() => recordStats(props.game))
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
  gap: 7px;
  font-weight: 400;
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
  font-weight: 600;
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
  font-weight: 400;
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
