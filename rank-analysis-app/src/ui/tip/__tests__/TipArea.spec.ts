import { mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, nextTick, ref } from 'vue'
import { TipArea, vTip } from '..'

const detail = ref('')
const rows = ref([1, 2])
const disabled = ref(false)
const reads = vi.fn()
/** 插槽渲染次数 */
const slotRenders = vi.fn()

const Host = defineComponent({
  components: { TipArea },
  directives: { tip: vTip },
  setup() {
    const tip = (id: number) => ({
      content: () => {
        reads(id)
        return detail.value && `${detail.value}-${id}`
      }
    })
    return { rows, disabled, tip, slotRenders }
  },
  template: `
    <TipArea :disabled="disabled">
      <span v-for="id in rows" :key="id" v-tip="tip(id)" :class="'icon-' + id"><img /></span>
      <button v-tip="{ content: () => '按钮名', variant: 'popover' }">b</button>
      <i class="plain">无提示{{ slotRenders() }}</i>
    </TipArea>`
})

let wrapper: VueWrapper
const bubble = () => document.body.querySelector<HTMLElement>('.ui-tip')!
const text = () => bubble().textContent
/** 走完延迟并让 Vue 刷新 */
async function wait(ms = 100) {
  await vi.advanceTimersByTimeAsync(ms)
  await nextTick()
}
function fire(selector: string, type: string, related: Element | null = null) {
  const el = wrapper.element.parentElement!.querySelector(selector)!
  el.dispatchEvent(new MouseEvent(type, { bubbles: true, relatedTarget: related }))
}

describe('共用提示框', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    detail.value = '说明'
    rows.value = [1, 2]
    disabled.value = false
    reads.mockClear()
    slotRenders.mockReturnValue('')
    wrapper = mount(Host, { attachTo: document.body })
  })
  afterEach(() => {
    wrapper.unmount()
    document.body.innerHTML = ''
    vi.useRealTimers()
  })

  it('整个区域只有一个气泡，内容到悬停时才计算', async () => {
    expect(document.body.querySelectorAll('.ui-tip')).toHaveLength(1)
    expect(reads).not.toHaveBeenCalled()
    // 命中目标内部的子元素也算
    fire('.icon-2 img', 'mouseover')
    await wait(99)
    expect(text()).toBe('')
    await wait(1)
    expect(text()).toBe('说明-2')
    expect(reads.mock.calls.every(([id]) => id === 2)).toBe(true)
  })

  it('悬停不让区域里的内容重新渲染', async () => {
    slotRenders.mockClear()
    fire('.icon-1', 'mouseover')
    await wait()
    expect(text()).toBe('说明-1')
    expect(slotRenders).not.toHaveBeenCalled()
  })

  it('移到另一个目标换内容，移出后收起', async () => {
    fire('.icon-1', 'mouseover')
    await wait()
    fire('.icon-1', 'mouseout', document.querySelector('.icon-2'))
    fire('.icon-2', 'mouseover')
    await wait()
    expect(text()).toBe('说明-2')
    fire('.icon-2', 'mouseout', document.querySelector('.plain'))
    await wait()
    expect(text()).toBe('')
  })

  it('鼠标移到气泡上时保持，离开气泡后收起', async () => {
    fire('.icon-1', 'mouseover')
    await wait()
    fire('.icon-1', 'mouseout', bubble())
    bubble().dispatchEvent(new MouseEvent('mouseenter'))
    await wait(500)
    expect(text()).toBe('说明-1')
    bubble().dispatchEvent(new MouseEvent('mouseleave'))
    await wait()
    expect(text()).toBe('')
  })

  it('悬停期间数据到达或变化，内容跟着更新', async () => {
    detail.value = ''
    fire('.icon-1', 'mouseover')
    await wait()
    expect(text()).toBe('')
    detail.value = '详情'
    await wait(0)
    expect(text()).toBe('详情-1')
    detail.value = '新详情'
    await wait(0)
    expect(text()).toBe('新详情-1')
  })

  // jsdom 没有 popover API，走的正是退路分支
  it('不支持 popover 时靠 display 显隐，内容更新不会把它藏回去', async () => {
    expect(bubble().style.display).toBe('none')
    fire('.icon-1', 'mouseover')
    await wait()
    detail.value = '新说明'
    await wait(0)
    expect(bubble().style.display).toBe('')
    fire('.icon-1', 'mouseout')
    await wait()
    expect(bubble().style.display).toBe('none')
  })

  it('目标元素被移除后收起', async () => {
    fire('.icon-1', 'mouseover')
    await wait()
    rows.value = [2]
    await wait(0)
    expect(text()).toBe('')
  })

  it('滚动、按 Esc、区域停用时收起', async () => {
    const show = async () => {
      fire('.icon-1', 'mouseout')
      await wait()
      fire('.icon-1', 'mouseover')
      await wait()
      expect(text()).toBe('说明-1')
    }
    await show()
    document.dispatchEvent(new Event('scroll'))
    await wait(0)
    expect(text()).toBe('')
    await show()
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await wait()
    expect(text()).toBe('')
    await show()
    disabled.value = true
    await wait(0)
    expect(text()).toBe('')
    fire('.icon-2', 'mouseover')
    await wait()
    expect(text()).toBe('')
  })

  it('卸载后旧节点还在文档里时，移入不会报错', async () => {
    // 模拟切页退场动画：组件已卸载，旧节点还没摘掉
    const icon = document.querySelector('.icon-1')!
    const oldRoot = icon.parentElement!
    const errors = vi.fn()
    wrapper.unmount()
    document.body.appendChild(oldRoot)
    const observe = vi.spyOn(MutationObserver.prototype, 'observe').mockImplementation(errors)
    icon.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }))
    await wait()
    expect(errors).not.toHaveBeenCalled()
    expect(icon.hasAttribute('data-ui-tip')).toBe(true)
    observe.mockRestore()
    wrapper = mount(Host, { attachTo: document.body })
  })

  it('延迟期间目标移出区域则不显示', async () => {
    fire('.icon-1', 'mouseover')
    document.body.appendChild(document.querySelector('.icon-1')!)
    await wait()
    expect(text()).toBe('')
  })

  it('键盘聚焦出提示，失焦收起', async () => {
    const button = document.querySelector('button')!
    // jsdom 不区分聚焦来源
    vi.spyOn(button, 'matches').mockReturnValue(true)
    button.focus()
    await wait()
    expect(text()).toBe('按钮名')
    expect(bubble().classList).toContain('ui-tip--popover')
    button.blur()
    await wait()
    expect(text()).toBe('')
  })

  it('鼠标点击带来的焦点不出提示', async () => {
    const button = document.querySelector('button')!
    vi.spyOn(button, 'matches').mockReturnValue(false)
    button.focus()
    await wait()
    expect(text()).toBe('')
  })
})
