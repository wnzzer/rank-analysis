<!--
  按功能指定模型（默认收起）：每个功能一行。
  没改过的显示实际会用的模型与来源（内置推荐 / 跟随默认）；改过的显示用户填的值，可恢复。
  「实际会用哪个」由 Rust `explain_ai_models` 给出，与真正发请求同一套取值，不会说一套做一套。
-->
<script setup lang="ts">
import { ref, watch } from 'vue'
import { NButton, NCollapse, NCollapseItem } from 'naive-ui'
import { explainSceneModels } from '@renderer/services/ai/modelConfig'
import type {
  AiScene,
  ConfigurableProvider,
  ModelSettings,
  SceneModelExplain
} from '@renderer/services/ai/modelConfig'
import ModelInput from './ModelInput.vue'

/**
 * @property provider - 内置服务还是自定义接入点
 * @property settings - 用户改过的模型（变化即重新向 Rust 要解释）
 * @property options - 接入点的模型列表（拉不到为空数组）
 */
const props = defineProps<{
  provider: ConfigurableProvider
  settings: ModelSettings
  options: string[]
}>()

const emit = defineEmits<{
  /** 用户给某个功能指定了模型（空串 = 恢复跟随） */
  save: [scene: AiScene, model: string]
}>()

/** 各功能「去掉自己的覆盖后」会用的模型（Rust 读远程配置与已保存的 aiModels 算出） */
const rows = ref<SceneModelExplain[]>([])
/** 请求代次：调用重叠时（快速切服务 / 连续保存）只认最后一次发出的结果 */
let seq = 0

// Rust 读的是已保存的配置：父组件在保存成功后才换上新的 models，切服务时换 provider，
// 两者任一变化都重新要一次，占位文案才不会停在旧值
watch(
  () => [props.provider, props.settings.models] as const,
  async ([provider]) => {
    const mine = ++seq
    const next = await explainSceneModels(provider)
    if (mine === seq) rows.value = next
  },
  { immediate: true, deep: true }
)

/** 用户给这个功能单独填的值；没填为空串 */
function own(scene: AiScene): string {
  return props.settings.models[props.provider][scene] ?? ''
}

/** 没单独指定时显示在输入框里的提示：实际会用哪个模型、为什么 */
function followText(row: SceneModelExplain): string {
  if (row.source === 'recommended') return `内置推荐：${row.model}`
  return row.model ? `跟随默认：${row.model}` : '跟随默认（还没填默认模型）'
}
</script>

<template>
  <n-collapse class="scene-models">
    <n-collapse-item title="按功能指定模型" name="scenes">
      <div v-for="row in rows" :key="row.key" class="scene" :data-test="`scene-${row.key}`">
        <span class="scene__label">{{ row.label }}</span>
        <ModelInput
          class="scene__input"
          :value="own(row.key)"
          :options="options"
          :placeholder="followText(row)"
          @commit="(m: string) => emit('save', row.key, m)"
        />
        <n-button
          v-if="own(row.key)"
          text
          type="primary"
          class="scene__reset"
          data-test="scene-reset"
          @click="emit('save', row.key, '')"
        >
          恢复
        </n-button>
        <span v-else class="scene__reset" />
      </div>
    </n-collapse-item>
  </n-collapse>
</template>

<style scoped>
.scene-models {
  width: 100%;
  max-width: 520px;
}
.scene {
  display: flex;
  align-items: center;
  gap: var(--space-8);
  margin-bottom: var(--space-8);
}
.scene__label {
  flex: 0 0 96px;
  font-size: var(--font-size-sm);
  color: var(--text-secondary);
}
.scene__input {
  flex: 1;
  min-width: 0;
}
.scene__reset {
  flex: 0 0 32px;
  font-size: var(--font-size-sm);
}
</style>
