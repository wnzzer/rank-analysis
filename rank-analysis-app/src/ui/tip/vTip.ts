/**
 * `v-tip`：把提示内容挂在元素上，不加任何监听、不建任何组件实例
 *
 * 监听和气泡都在外层的 `TipArea` 里（事件委托）。
 */
import type { Directive, VNodeChild } from 'vue'

export type TipPlacement = 'top' | 'bottom' | 'left' | 'right'

export interface TipSpec {
  /**
   * 悬停时才调用。返回空值时不显示；读到的响应式数据变化后气泡跟着更新。
   * 返回组件 VNode 时样式要写在该组件里：这里建的 VNode 不带调用方的 scoped 标记。
   */
  content: () => VNodeChild
  /** 默认 top；空间不够时自动换到对侧 */
  placement?: TipPlacement
  /** tooltip：深底气泡（默认）；popover：跟随主题的浅底/深底气泡 */
  variant?: 'tooltip' | 'popover'
  /** 气泡内容区最大宽度（px） */
  maxWidth?: number
}

export const TIP_ATTR = 'data-ui-tip'
/** 正在显示提示的元素内容变化时派发，冒泡到 TipArea */
export const TIP_UPDATE_EVENT = 'ui-tip-update'

export type TipElement = HTMLElement & { uiTip?: TipSpec; uiTipActive?: boolean }

export const vTip: Directive<TipElement, TipSpec> = {
  beforeMount(el, { value }) {
    el.uiTip = value
    el.setAttribute(TIP_ATTR, '')
  },
  updated(el, { value }) {
    el.uiTip = value
    // 父组件重渲染时同一元素可能换了对象（列表复用节点），只有正在看的那个需要通知
    if (el.uiTipActive) el.dispatchEvent(new CustomEvent(TIP_UPDATE_EVENT, { bubbles: true }))
  }
}
