/**
 * 气泡定位：纯函数，规则与原先 naive-ui（vueuc follower）一致
 *
 * 主轴放不下且对侧更宽时换边；交叉轴居中放不下时改为对齐目标的一端；
 * 最后夹进视口，保证不被裁切。不用 CSS 锚点定位（旧版 WebView2 不支持）。
 */
import type { TipPlacement } from './vTip'

/** 气泡与目标的间距（含箭头），同 naive 的 space-arrow */
const GAP = 10
/** 箭头中心距气泡端点的最小距离：arrowOffset 10px + 旋转后半宽 */
const ARROW_INSET = 14.24

export interface Box {
  top: number
  left: number
  right: number
  bottom: number
  width: number
  height: number
}

export interface Placed {
  side: TipPlacement
  left: number
  top: number
  /** 箭头中心沿气泡边缘的偏移（px） */
  arrow: number
}

const OPPOSITE = { top: 'bottom', bottom: 'top', left: 'right', right: 'left' } as const

const clamp = (v: number, min: number, max: number) => Math.min(Math.max(v, min), max)

export function placeTip(
  anchor: Box,
  size: { width: number; height: number },
  preferred: TipPlacement,
  viewport: { width: number; height: number }
): Placed {
  const space = {
    top: anchor.top,
    bottom: viewport.height - anchor.bottom,
    left: anchor.left,
    right: viewport.width - anchor.right
  }
  const vertical = preferred === 'top' || preferred === 'bottom'
  const need = (vertical ? size.height : size.width) + GAP
  const side =
    space[preferred] < need && space[OPPOSITE[preferred]] > space[preferred]
      ? OPPOSITE[preferred]
      : preferred

  // 交叉轴：水平方向（上下弹出）或垂直方向（左右弹出）
  const length = vertical ? size.width : size.height
  const limit = vertical ? viewport.width : viewport.height
  const start = vertical ? anchor.left : anchor.top
  const end = vertical ? anchor.right : anchor.bottom
  const overhang = (length - (end - start)) / 2
  let align: 'start' | 'center' | 'end' = 'center'
  if (start < overhang || limit - end < overhang) align = start > limit - end ? 'end' : 'start'
  const aligned =
    align === 'start' ? start : align === 'end' ? end - length : (start + end - length) / 2
  const cross = clamp(aligned, 0, Math.max(0, limit - length))

  // 箭头默认指向目标中心；贴端对齐时固定在端点附近（同 naive）
  const arrowAt =
    align === 'start' && cross === aligned
      ? ARROW_INSET
      : align === 'end' && cross === aligned
        ? length - ARROW_INSET
        : (start + end) / 2 - cross
  const arrow = clamp(arrowAt, ARROW_INSET, Math.max(ARROW_INSET, length - ARROW_INSET))

  const main =
    side === 'top'
      ? anchor.top - GAP - size.height
      : side === 'bottom'
        ? anchor.bottom + GAP
        : side === 'left'
          ? anchor.left - GAP - size.width
          : anchor.right + GAP
  const mainMax = vertical ? viewport.height - size.height : viewport.width - size.width
  const along = clamp(main, 0, Math.max(0, mainMax))

  return {
    side,
    left: Math.round(vertical ? cross : along),
    top: Math.round(vertical ? along : cross),
    arrow
  }
}
