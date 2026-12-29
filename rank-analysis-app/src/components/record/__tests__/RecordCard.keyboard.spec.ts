import { shallowMount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('vue-router', async importOriginal => ({
  ...(await importOriginal<typeof import('vue-router')>()),
  useRoute: () => ({ query: {} }),
  useRouter: () => ({ push: vi.fn() })
}))
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(() => new Promise(() => {})) }))

import RecordCard from '../RecordCard.vue'

const games = {
  gameId: 1,
  gameDuration: 1800,
  gameCreationDate: '2026-01-01T00:00:00Z',
  gameMode: 'CLASSIC',
  queueId: 420,
  participantIdentities: [],
  gameDetail: { participants: [], participantIdentities: [] },
  participants: [{ championId: 1, teamId: 100, stats: { win: true } }]
}

describe('RecordCard 键盘打开详情', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })

  const mountCard = () =>
    shallowMount(RecordCard, {
      props: { games } as never,
      global: { stubs: { NCard: { template: '<div><button class="inner">队友</button></div>' } } }
    })

  it('焦点在卡片本身时按回车打开详情', async () => {
    const wrapper = mountCard()
    await wrapper.trigger('keyup.enter')
    expect(wrapper.emitted('open-detail')).toHaveLength(1)
  })

  it('焦点在卡片内部按钮上时按回车不打开详情', async () => {
    const wrapper = mountCard()
    await wrapper.find('.inner').trigger('keyup.enter')
    expect(wrapper.emitted('open-detail')).toBeUndefined()
  })
})
