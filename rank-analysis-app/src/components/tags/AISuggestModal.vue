<script setup lang="ts">
/**
 * AI 标签建议弹窗：订阅 Rust `suggest_tags` 的 Channel 事件（两阶段、可取消）。
 *
 * 关弹窗 / 卸载即取消在飞请求（计划决定 20）；在飞时被取消则下次打开重新请求，已有结果保留。
 * 结果缓存与反重复都在 Rust（进程内存）；采用后经 `mark_tag_suggestion_adopted` 标记。
 */
import { ref, watch, computed, onBeforeUnmount } from 'vue'
import { invoke, Channel } from '@tauri-apps/api/core'
import { NModal, NCard, NButton, NSpace, NText, NTag, NEmpty, NSpin } from 'naive-ui'
import type {
  TagEvent,
  TagSuggestion,
  TagConfig,
  TagSuggestOutcome
} from '@renderer/types/tagSuggest'

const props = defineProps<{ show: boolean }>()
const emit = defineEmits<{
  (e: 'update:show', v: boolean): void
  (e: 'adopted'): void // tells Tags.vue to refresh its list
}>()

/** 取消补发间隔：覆盖「取消先于 Rust 登记」的 IPC 乱序窗口 */
const CANCEL_RETRY_MS = 500
/** invoke 返回后等终止事件的宽限（Channel 投递与 invoke 响应不保证有序） */
const ORPHAN_GRACE_MS = 1500

let requestSeq = 0

const loading = ref(false)
const outcome = ref<TagSuggestOutcome | null>(null)
/** 加载阶段：profile = 归纳风格（阶段 1），naming = 起名（阶段 2） */
const stage = ref<'profile' | 'naming'>('profile')
/** 阶段 2 已收到的字数（进度提示） */
const namingChars = ref(0)
const adoptingIds = ref<Set<string>>(new Set())

/** 运行代次：发起新请求 / 关闭 / 卸载时自增，旧请求的事件靠它自我作废 */
let runToken = 0
/** 在飞请求的 requestId（收到终止事件后清空） */
let inFlight: string | null = null
/** 在飞请求的 Channel（取消时摘掉回调） */
let inFlightChannel: Channel<TagEvent> | null = null
/** 在飞请求是否已收到过事件（收到过说明 Rust 侧已登记，取消不会丢） */
let inFlightSeen = false
/** invoke 已返回但终止事件未到时的兜底定时器 */
let orphanTimer: ReturnType<typeof setTimeout> | null = null

function clearOrphanTimer(): void {
  if (orphanTimer) clearTimeout(orphanTimer)
  orphanTimer = null
}

function sendCancel(requestId: string): void {
  try {
    void invoke('cancel_ai_stream', { requestId }).catch(() => {})
  } catch {
    // 非 Tauri 环境 invoke 会同步抛错：取消只是优化，忽略
  }
}

/**
 * 取消在飞请求（同步发出、不等结果）。取消早于 Rust 登记会丢失，所以还没收到任何事件时
 * 补发一次延迟取消；正确性不依赖取消：旧 Channel 已摘回调、runToken 也已作废。
 */
function cancelInFlight(): void {
  clearOrphanTimer()
  if (!inFlight) return
  const requestId = inFlight
  const seen = inFlightSeen
  if (inFlightChannel) inFlightChannel.onmessage = () => {}
  inFlight = null
  inFlightChannel = null
  sendCancel(requestId)
  if (!seen) setTimeout(() => sendCancel(requestId), CANCEL_RETRY_MS)
}

function finish(next: TagSuggestOutcome): void {
  outcome.value = next
  loading.value = false
  // 已收尾：摘掉回调，之后同一通道的任何迟到事件都不再进来
  if (inFlightChannel) inFlightChannel.onmessage = () => {}
  inFlight = null
  inFlightChannel = null
  clearOrphanTimer()
}

function handleEvent(evt: TagEvent): void {
  switch (evt.kind) {
    case 'stage1Done':
      stage.value = 'naming'
      break
    case 'stage2':
      namingChars.value += evt.text.length
      break
    case 'done':
      finish({ kind: 'ok', result: evt.suggestions })
      break
    case 'insufficient':
      finish({ kind: 'insufficient', gameCount: evt.gameCount })
      break
    case 'error':
      finish(
        evt.parseError
          ? { kind: 'parseError', error: evt.message }
          : { kind: 'aiError', error: evt.message }
      )
      break
  }
}

async function load(force = false): Promise<void> {
  cancelInFlight()
  const token = ++runToken
  const requestId = `tag-suggest-${Date.now()}-${++requestSeq}`
  inFlight = requestId
  inFlightSeen = false
  loading.value = true
  stage.value = 'profile'
  namingChars.value = 0

  const channel = new Channel<TagEvent>()
  inFlightChannel = channel
  channel.onmessage = evt => {
    if (token !== runToken) return
    inFlightSeen = true
    handleEvent(evt)
  }
  try {
    await invoke('suggest_tags', { request: { requestId, force }, onEvent: channel })
    // 命令返回却没有终止事件（如 Rust 侧 Channel 发送失败按取消处理）：宽限后仍未收尾则报错
    if (token === runToken && inFlight === requestId) {
      clearOrphanTimer()
      orphanTimer = setTimeout(() => {
        if (token === runToken && inFlight === requestId) {
          finish({ kind: 'aiError', error: 'AI 标签建议意外中断，请重试' })
        }
      }, ORPHAN_GRACE_MS)
    }
  } catch (e) {
    if (token !== runToken) return
    finish({ kind: 'aiError', error: (e as Error)?.message || String(e) || '未知错误' })
  }
}

/** 关闭 / 卸载：取消在飞请求并作废其事件；已有结果保留 */
function abort(): void {
  if (!inFlight) return
  cancelInFlight()
  runToken++
  loading.value = false
}

watch(
  () => props.show,
  isShown => {
    if (!isShown) {
      abort()
      return
    }
    if (outcome.value === null && !loading.value) void load(false)
  },
  { immediate: true }
)

onBeforeUnmount(() => {
  abort()
  runToken++
})

const sections = computed(() => {
  if (outcome.value?.kind !== 'ok') return []
  return [
    {
      title: '好标签（赢局共同点）',
      items: outcome.value.result.good,
      tagType: 'success' as const,
      emptyText: '无（最近没有赢局）'
    },
    {
      title: '坏标签（输局共同点）',
      items: outcome.value.result.bad,
      tagType: 'error' as const,
      emptyText: '无（最近没有输局）'
    }
  ]
})

const loadingText = computed(() =>
  stage.value === 'profile'
    ? 'AI 分析中（约 5-10s）'
    : `AI 起名中…（已收到 ${namingChars.value} 字）`
)

async function adopt(s: TagSuggestion) {
  if (adoptingIds.value.has(s.id)) return
  if (outcome.value?.kind !== 'ok') return // defensive

  adoptingIds.value.add(s.id)
  try {
    const existing = await invoke<TagConfig[]>('get_all_tag_configs')
    // Strip adopted marker before saving
    const { adopted: _adopted, ...clean } = s
    await invoke('save_tag_configs', { configs: [...existing, clean] })
    // 结果缓存在 Rust：标记失败只影响下次打开时的灰态，不阻断采用
    void invoke('mark_tag_suggestion_adopted', { suggestionId: s.id }).catch(() => {})

    // Reflect adopted state in current view
    if (outcome.value?.kind === 'ok') {
      const tagged = outcome.value.result.good.find(x => x.id === s.id)
      if (tagged) tagged.adopted = true
      const tagged2 = outcome.value.result.bad.find(x => x.id === s.id)
      if (tagged2) tagged2.adopted = true
    }
    emit('adopted')
  } catch (e) {
    console.error('采用标签失败', e)
  } finally {
    adoptingIds.value.delete(s.id)
  }
}

function close() {
  emit('update:show', false)
}
</script>

<template>
  <n-modal :show="show" @update:show="close">
    <n-card style="width: 720px; max-height: 80vh; overflow: auto" title="AI 看了你最近 20 把">
      <template #header-extra>
        <n-button size="small" :loading="loading" @click="load(true)">🔄 重新生成</n-button>
      </template>

      <div v-if="loading" data-test="tag-suggest-loading" style="padding: 40px; text-align: center">
        <n-spin />
        <div style="margin-top: var(--space-12); color: var(--n-text-color-disabled)">
          {{ loadingText }}
        </div>
      </div>

      <div v-else-if="outcome?.kind === 'insufficient'" data-test="tag-suggest-insufficient">
        <n-empty :description="`近期对局太少（${outcome.gameCount} 局），打几局再来`" />
      </div>

      <div v-else-if="outcome?.kind === 'aiError'" data-test="tag-suggest-error">
        <n-empty description="AI 暂时不可用">
          <template #extra>
            <n-button @click="load(true)">重试</n-button>
            <n-text
              depth="3"
              style="display: block; margin-top: var(--space-8); font-size: var(--font-size-sm)"
            >
              {{ outcome.error }}
            </n-text>
          </template>
        </n-empty>
      </div>

      <div v-else-if="outcome?.kind === 'parseError'" data-test="tag-suggest-error">
        <n-empty description="AI 输出格式异常，点重新生成">
          <template #extra>
            <n-button @click="load(true)">重新生成</n-button>
          </template>
        </n-empty>
      </div>

      <div v-else-if="outcome?.kind === 'ok'" data-test="tag-suggest-ok">
        <n-text
          v-if="outcome.result.droppedCount > 0"
          depth="3"
          style="font-size: var(--font-size-sm)"
        >
          AI 产出
          {{ outcome.result.good.length + outcome.result.bad.length + outcome.result.droppedCount }}
          条建议，{{ outcome.result.droppedCount }} 条无效已过滤
        </n-text>

        <div v-if="outcome.result.good.length === 0 && outcome.result.bad.length === 0">
          <n-empty description="这次没产出有效建议">
            <template #extra>
              <n-button @click="load(true)">重新生成</n-button>
            </template>
          </n-empty>
        </div>

        <template v-else>
          <template v-for="section in sections" :key="section.title">
            <div class="section-title" :style="{ marginTop: 'var(--space-16)' }">
              {{ section.title }}
            </div>
            <n-space v-if="section.items.length > 0">
              <n-card
                v-for="s in section.items"
                :key="s.id"
                size="small"
                style="width: 220px"
                :style="s.adopted ? 'opacity: 0.5' : ''"
              >
                <n-tag :type="section.tagType" size="small" round>{{ s.name }}</n-tag>
                <div
                  style="
                    margin-top: var(--space-8);
                    font-size: var(--font-size-sm);
                    color: var(--n-text-color-2);
                  "
                >
                  {{ s.desc }}
                </div>
                <n-button
                  size="small"
                  type="primary"
                  style="margin-top: var(--space-8); width: 100%"
                  :disabled="s.adopted || adoptingIds.has(s.id)"
                  :loading="adoptingIds.has(s.id)"
                  @click="adopt(s)"
                >
                  {{ s.adopted ? '已采用' : '采用' }}
                </n-button>
              </n-card>
            </n-space>
            <div v-else style="color: var(--n-text-color-disabled); font-size: var(--font-size-sm)">
              {{ section.emptyText }}
            </div>
          </template>
        </template>
      </div>
    </n-card>
  </n-modal>
</template>

<style scoped>
.section-title {
  font-weight: 600;
  margin-bottom: var(--space-8);
}
</style>
