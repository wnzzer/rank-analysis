import type { TipElement } from './vTip'

/** TipArea 写、TipBubble 读 */
export interface TipState {
  /** 当前目标；null 表示收起 */
  anchor: TipElement | null
  /** 同一目标的内容变了（指令换了新对象）时递增 */
  revision: number
  /** 收起时跳过退场动画（滚动、目标被移除） */
  instant: boolean
}
