<template>
  <Teleport to="body">
    <div
      ref="bubble"
      class="ui-tip"
      :class="`ui-tip--${shown?.variant ?? 'tooltip'}`"
      :popover="nativePopover ? 'manual' : undefined"
      role="tooltip"
      @mouseenter="emit('enter')"
      @mouseleave="emit('leave', $event)"
    >
      <template v-if="shown">
        <div class="ui-tip__arrow-wrap"><div class="ui-tip__arrow" /></div>
        <div
          class="ui-tip__body"
          :style="shown.maxWidth ? { maxWidth: `${shown.maxWidth}px` } : undefined"
        >
          <component :is="Body" />
        </div>
      </template>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
/** 整页唯一的气泡：内容、定位和进出场动画。何时显示由 TipArea 决定 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import type { VNodeChild } from 'vue'
import { placeTip } from './placeTip'
import type { TipState } from './tipState'
import type { TipElement, TipSpec } from './vTip'

const props = defineProps<{ state: TipState }>()

const emit = defineEmits<{ enter: []; leave: [event: MouseEvent] }>()

const DURATION = 150
const nativePopover = typeof HTMLElement.prototype.showPopover === 'function'

const bubble = ref<HTMLElement>()
/** 画面上的内容；退场动画期间保留，结束后清空 */
const shown = shallowRef<(TipSpec & { node: VNodeChild }) | null>(null)
let animation: Animation | undefined
let open = false

const current = computed(() => {
  void props.state.revision
  const spec = props.state.anchor?.uiTip
  if (!spec) return null
  const node = spec.content()
  return node === null || node === undefined || node === false || node === ''
    ? null
    : { ...spec, node }
})

const Body = () => shown.value?.node

function place() {
  const el = bubble.value
  const anchor = props.state.anchor
  if (!el || !anchor || !shown.value) return
  // offsetWidth/Height 不受进场 scale 影响
  const placed = placeTip(
    anchor.getBoundingClientRect(),
    { width: el.offsetWidth, height: el.offsetHeight },
    shown.value.placement ?? 'top',
    { width: document.documentElement.clientWidth, height: document.documentElement.clientHeight }
  )
  el.dataset.side = placed.side
  el.style.left = `${placed.left}px`
  el.style.top = `${placed.top}px`
  el.style.setProperty('--ui-tip-arrow', `${placed.arrow}px`)
}

function setOpen(value: boolean) {
  const el = bubble.value
  if (!el || open === value) return
  open = value
  if (!nativePopover) el.style.display = value ? '' : 'none'
  else if (value) el.showPopover()
  else el.hidePopover()
}

function close() {
  setOpen(false)
  animation?.cancel()
  animation = undefined
  shown.value = null
}

function animate(entering: boolean) {
  const el = bubble.value
  animation?.cancel()
  animation = undefined
  if (!el?.animate) return
  const frames = [
    { opacity: 0, transform: 'scale(0.85)' },
    { opacity: 1, transform: 'scale(1)' }
  ]
  animation = el.animate(entering ? frames : frames.reverse(), {
    duration: DURATION,
    easing: entering ? 'cubic-bezier(0, 0, 0.2, 1)' : 'cubic-bezier(0.4, 0, 1, 1)',
    fill: entering ? 'none' : 'forwards'
  })
}

/** 上一次进场的目标：同一目标只更新内容，不重播动画 */
let entered: TipElement | null = null

watch(
  [() => props.state.anchor, current],
  async ([anchor, next]) => {
    if (anchor && next) {
      const enter = entered !== anchor
      entered = anchor
      shown.value = next
      await nextTick()
      if (props.state.anchor !== anchor) return
      setOpen(true)
      place()
      if (enter) animate(true)
      return
    }
    entered = null
    if (!shown.value) return
    if (props.state.instant || !bubble.value?.animate) return close()
    animate(false)
    if (animation) animation.onfinish = close
  },
  { flush: 'post' }
)

// 退路：不支持 popover 时靠 display 开关。不能写在模板 :style 里，重渲染会把它写回 none
onMounted(() => {
  if (nativePopover || !bubble.value) return
  bubble.value.style.zIndex = '5000'
  bubble.value.style.display = open ? '' : 'none'
})

onBeforeUnmount(close)
</script>

<!-- 气泡挂在 body 下，且要覆盖浏览器给 [popover] 的默认样式，因此不加 scoped。
     数值对齐原 naive-ui 的 Tooltip / Popover 主题 -->
<style>
.ui-tip {
  position: fixed;
  inset: auto;
  left: 0;
  top: 0;
  margin: 0;
  border: 0;
  padding: var(--space-8) var(--space-12);
  overflow: visible;
  width: max-content;
  max-width: 100vw;
  box-sizing: border-box;
  border-radius: var(--radius-overlay);
  font-size: var(--font-size-base);
  line-height: 1.6;
  word-break: break-word;
  --ui-tip-bg: var(--tip-bg);
  background-color: var(--ui-tip-bg);
  color: var(--tip-text);
  box-shadow: var(--tip-shadow);
}

.ui-tip--popover {
  --ui-tip-bg: var(--tip-popover-bg);
  padding: var(--space-8) 14px;
  color: var(--tip-popover-text);
}

.ui-tip[data-side='top'] {
  transform-origin: var(--ui-tip-arrow) 100%;
}
.ui-tip[data-side='bottom'] {
  transform-origin: var(--ui-tip-arrow) 0;
}
.ui-tip[data-side='left'] {
  transform-origin: 100% var(--ui-tip-arrow);
}
.ui-tip[data-side='right'] {
  transform-origin: 0 var(--ui-tip-arrow);
}

/* 箭头：贴在气泡一侧的裁切框里放一个旋转 45° 的方块 */
.ui-tip__arrow-wrap {
  position: absolute;
  overflow: hidden;
  pointer-events: none;
}

.ui-tip__arrow {
  position: absolute;
  width: 8.484px;
  height: 8.484px;
  transform: rotate(45deg);
  background-color: var(--ui-tip-bg);
  box-shadow: 0 0 8px 0 rgba(0, 0, 0, 0.12); /* theme-fixed: 箭头投影两主题一致 */
}

.ui-tip[data-side='top'] .ui-tip__arrow-wrap,
.ui-tip[data-side='bottom'] .ui-tip__arrow-wrap {
  left: 0;
  right: 0;
  height: 10px;
}
.ui-tip[data-side='left'] .ui-tip__arrow-wrap,
.ui-tip[data-side='right'] .ui-tip__arrow-wrap {
  top: 0;
  bottom: 0;
  width: 10px;
}
.ui-tip[data-side='top'] .ui-tip__arrow-wrap {
  top: 100%;
}
.ui-tip[data-side='bottom'] .ui-tip__arrow-wrap {
  bottom: 100%;
}
.ui-tip[data-side='left'] .ui-tip__arrow-wrap {
  left: 100%;
}
.ui-tip[data-side='right'] .ui-tip__arrow-wrap {
  right: 100%;
}

.ui-tip[data-side='top'] .ui-tip__arrow,
.ui-tip[data-side='bottom'] .ui-tip__arrow {
  left: calc(var(--ui-tip-arrow) - 4.242px);
}
.ui-tip[data-side='left'] .ui-tip__arrow,
.ui-tip[data-side='right'] .ui-tip__arrow {
  top: calc(var(--ui-tip-arrow) - 4.242px);
}
.ui-tip[data-side='top'] .ui-tip__arrow {
  top: -4.242px;
}
.ui-tip[data-side='bottom'] .ui-tip__arrow {
  bottom: -4.242px;
}
.ui-tip[data-side='left'] .ui-tip__arrow {
  left: -4.242px;
}
.ui-tip[data-side='right'] .ui-tip__arrow {
  right: -4.242px;
}
</style>
