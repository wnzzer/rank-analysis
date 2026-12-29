<template>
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
</template>

<script setup lang="ts">
/** 战绩卡统计区的悬停说明（内容由 RecordStats 算好传入） */
import type { QuickScore } from '@renderer/types/domain/match'

defineProps<{
  quick?: QuickScore
  /** 是否拿到了完整对局数据，决定缺分原因的文案 */
  hasDetail: boolean
  conversion: string
  comparison?: QuickScore['comparison']
  /** 与基准相比的高低文案 */
  relative: string
}>()
</script>

<style scoped>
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
