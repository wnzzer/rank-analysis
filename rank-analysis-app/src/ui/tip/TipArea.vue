<template>
  <!-- display: contents：只为接收委托事件，不参与布局 -->
  <div ref="root" style="display: contents">
    <slot />
  </div>
  <!-- 气泡单独成组件，且这里只传对象、不读它的字段：
       否则每次悬停都会让插槽里的整个列表重新渲染 -->
  <TipBubble :state="state" @enter="clearHide" @leave="onBubbleLeave" />
</template>

<script setup lang="ts">
/**
 * 共用提示框的作用域
 *
 * 包住任意容器，容器内带 `v-tip` 的元素共用一个气泡。整页放一个即可。
 * 鼠标悬停和键盘聚焦都会触发；滚动、缩放窗口、按 Esc、目标被移除时收起。
 *
 * @example
 * ```vue
 * <TipArea>
 *   <img v-tip="{ content: () => item.name }" :alt="item.name" />
 * </TipArea>
 * ```
 */
import { onBeforeUnmount, onDeactivated, onMounted, ref, shallowReactive, watch } from 'vue'
import TipBubble from './TipBubble.vue'
import type { TipState } from './tipState'
import { TIP_ATTR, TIP_UPDATE_EVENT, type TipElement } from './vTip'

const props = defineProps<{
  /** 为 true 时收起并忽略新的悬停（列表刷新中等） */
  disabled?: boolean
}>()

/** 出现与消失的延迟，同原 naive-ui 默认值 */
const DELAY = 100

const root = ref<HTMLElement>()
const state = shallowReactive<TipState>({ anchor: null, revision: 0, instant: false })

let pending: TipElement | null = null
let showTimer: ReturnType<typeof setTimeout> | undefined
let hideTimer: ReturnType<typeof setTimeout> | undefined
/** 目标可能被整块替换（翻页、筛选），只在显示期间观察 */
const observer = new MutationObserver(() => {
  if (state.anchor && !state.anchor.isConnected) hide(true)
})

function clearShow() {
  clearTimeout(showTimer)
  pending = null
}

function clearHide() {
  clearTimeout(hideTimer)
  hideTimer = undefined
}

function setAnchor(el: TipElement | null) {
  if (state.anchor) state.anchor.uiTipActive = false
  state.anchor = el
  observer.disconnect()
  if (!el) return
  el.uiTipActive = true
  observer.observe(root.value!, { childList: true, subtree: true })
}

/** 立即收起并丢弃待显示的目标 */
function hide(skipAnimation = false) {
  clearShow()
  clearHide()
  state.instant = skipAnimation
  setAnchor(null)
}

function request(el: TipElement) {
  if (props.disabled) return
  if (el === state.anchor) {
    clearShow()
    clearHide()
    return
  }
  if (el === pending) return
  clearShow()
  pending = el
  showTimer = setTimeout(() => {
    pending = null
    // 切页退场动画期间旧节点仍在文档里，但本组件可能已卸载、root 已清空
    if (!el.isConnected || !root.value?.contains(el)) return
    clearHide()
    state.instant = false
    setAnchor(el)
  }, DELAY)
}

function release(el: TipElement) {
  if (el === pending) clearShow()
  if (el !== state.anchor || hideTimer !== undefined) return
  hideTimer = setTimeout(() => {
    hideTimer = undefined
    state.instant = false
    setAnchor(null)
  }, DELAY)
}

const tipOf = (target: EventTarget | null) =>
  target instanceof Element ? target.closest<TipElement>(`[${TIP_ATTR}]`) : null

/** 移入目标内部的子元素不算离开 */
function onOut(event: MouseEvent | FocusEvent) {
  const el = tipOf(event.target)
  if (!el || (event.relatedTarget instanceof Node && el.contains(event.relatedTarget))) return
  release(el)
}

function onOver(event: Event) {
  const el = tipOf(event.target)
  if (el) request(el)
}

/** 鼠标点击带来的焦点不弹提示 */
function onFocus(event: FocusEvent) {
  const target = event.target as Element
  try {
    if (!target.matches(':focus-visible')) return
  } catch {
    // 不认识 :focus-visible 的环境按键盘聚焦处理
  }
  onOver(event)
}

function onBubbleLeave(event: MouseEvent) {
  const el = state.anchor
  if (!el || (event.relatedTarget instanceof Node && el.contains(event.relatedTarget))) return
  release(el)
}

function onUpdate() {
  state.revision += 1
}

function onScroll(event: Event) {
  const scroller = event.target as Node
  const target = state.anchor ?? pending
  if (target && scroller.contains(target)) hide(true)
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') hide()
}

const onResize = () => hide(true)

watch(
  () => props.disabled,
  disabled => disabled && hide(true)
)

const rootEvents = [
  ['mouseover', onOver],
  ['mouseout', onOut],
  ['focusin', onFocus],
  ['focusout', onOut],
  [TIP_UPDATE_EVENT, onUpdate]
] as [string, EventListener][]

onMounted(() => {
  for (const [name, handler] of rootEvents) root.value!.addEventListener(name, handler)
  document.addEventListener('scroll', onScroll, { capture: true, passive: true })
  document.addEventListener('keydown', onKeydown)
  window.addEventListener('resize', onResize)
})

onDeactivated(() => hide(true))

onBeforeUnmount(() => {
  hide(true)
  for (const [name, handler] of rootEvents) root.value?.removeEventListener(name, handler)
  document.removeEventListener('scroll', onScroll, true)
  document.removeEventListener('keydown', onKeydown)
  window.removeEventListener('resize', onResize)
})
</script>
