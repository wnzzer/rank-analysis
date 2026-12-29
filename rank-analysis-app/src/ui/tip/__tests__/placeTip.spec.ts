import { describe, expect, it } from 'vitest'
import { placeTip, type Box } from '../placeTip'

const box = (left: number, top: number, width = 24, height = 24): Box => ({
  left,
  top,
  width,
  height,
  right: left + width,
  bottom: top + height
})
const view = { width: 800, height: 600 }
const size = { width: 200, height: 100 }

describe('提示气泡定位', () => {
  it('空间够时居中放在首选一侧，箭头指向目标中心', () => {
    expect(placeTip(box(400, 300), size, 'top', view)).toEqual({
      side: 'top',
      left: 312,
      top: 190,
      arrow: 100
    })
  })
  it('首选一侧放不下时换到对侧', () => {
    expect(placeTip(box(400, 20), size, 'top', view)).toMatchObject({ side: 'bottom', top: 54 })
    expect(placeTip(box(400, 570), size, 'bottom', view).side).toBe('top')
    expect(placeTip(box(30, 300), size, 'left', view)).toMatchObject({ side: 'right', left: 64 })
    expect(placeTip(box(760, 300), size, 'right', view).side).toBe('left')
  })
  it('靠左右边缘时对齐目标的一端', () => {
    expect(placeTip(box(10, 300), size, 'top', view)).toMatchObject({ left: 10, arrow: 14.24 })
    const right = placeTip(box(766, 300), size, 'top', view)
    expect(right.left).toBe(590)
    expect(right.arrow).toBeCloseTo(185.76)
  })
  it('靠上下边缘的左右气泡对齐目标的一端', () => {
    expect(placeTip(box(400, 4), size, 'left', view).top).toBe(4)
    expect(placeTip(box(400, 570), size, 'left', view).top).toBe(494)
  })
  it('任何位置都不超出视口', () => {
    for (const x of [-10, 0, 400, 790])
      for (const y of [-10, 0, 300, 590])
        for (const placement of ['top', 'bottom', 'left', 'right'] as const) {
          const p = placeTip(box(x, y), size, placement, view)
          expect(p.left).toBeGreaterThanOrEqual(0)
          expect(p.left).toBeLessThanOrEqual(view.width - size.width)
          expect(p.top).toBeGreaterThanOrEqual(0)
          expect(p.top).toBeLessThanOrEqual(view.height - size.height)
        }
  })
})
