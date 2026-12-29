/** 首页每个请求独立加载、重试。依赖上游数据的区块沿用上游的加载和错误状态。 */
import { computed, shallowRef, watchEffect, type ComputedRef } from 'vue'

type Result<T> =
  | { status: 'success'; data: T }
  | { status: 'empty' | 'loading'; data: null }
  | { status: 'error'; data: null; message: '没取到'; error: unknown }

export type HomeBlock<T> = ComputedRef<Result<T> & { retry: () => void }>

function result<T>(data: T | null | undefined): Result<T> {
  return data == null || data === '' || (Array.isArray(data) && !data.length)
    ? { status: 'empty', data: null }
    : { status: 'success', data }
}

/** 参数由同步 getter 捕获。切换玩家、换模式或重试时作废前一轮响应。 */
export function useHomeBlock<T>(request: () => Promise<T | null | undefined> | null): HomeBlock<T> {
  const state = shallowRef<Result<T>>({ status: 'empty', data: null })
  const revision = shallowRef(0)
  const retry = () => {
    revision.value++
  }
  watchEffect(async onCleanup => {
    void revision.value
    let active = true
    onCleanup(() => {
      active = false
    })
    try {
      const pending = request()
      if (!pending) {
        state.value = { status: 'empty', data: null }
        return
      }
      state.value = { status: 'loading', data: null }
      const data = await pending
      if (active) state.value = result(data)
    } catch (error) {
      if (active) state.value = { status: 'error', data: null, message: '没取到', error }
    }
  })
  return computed(() => ({ ...state.value, retry }))
}

/** 一次响应可以派生多个空态不同的区块，如好友、对手和标签。 */
export function project<T, U>(source: HomeBlock<T>, map: (data: T) => U | null): HomeBlock<U> {
  return computed(() => {
    const current = source.value
    if (current.status !== 'success') return current
    return { ...result(map(current.data)), retry: current.retry }
  })
}

/** 有前置数据时才调用命令，失败时只重试实际失败的接口。 */
export function dependent<T, U>(
  source: HomeBlock<T>,
  load: (value: T) => Promise<U> | null
): HomeBlock<U> {
  const child = useHomeBlock(() =>
    source.value.status === 'success' ? load(source.value.data) : null
  )
  return computed(() => (source.value.status === 'success' ? child.value : source.value))
}
