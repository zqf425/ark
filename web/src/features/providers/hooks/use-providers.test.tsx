// @vitest-environment jsdom
import { act } from 'react'
import { expect, it, vi } from 'vitest'
import type { ProviderListResponse } from '../../../shared/contracts'
import { installBrowserStubs, mountWithProviders } from '../../../shared/testing/react-harness'
import { listProviders, setDefaultProvider } from '../api/providers-api'
import { refreshCapabilities } from '../../runtime'
import { useProviders } from './use-providers'

vi.mock('../api/providers-api', () => ({ listProviders: vi.fn(), setDefaultProvider: vi.fn() }))
vi.mock('../../runtime', () => ({ refreshCapabilities: vi.fn() }))

function Observer() {
  const { defaultModel, setDefault } = useProviders()
  return <button onClick={() => void setDefault('a', 'new')}>{defaultModel}</button>
}

it('coalesces directory reads and keeps a slow GET from undoing a successful mutation across consumers', async () => {
  installBrowserStubs()
  let finish!: (value: ProviderListResponse) => void
  vi.mocked(listProviders).mockReturnValue(new Promise((resolve) => { finish = resolve }))
  vi.mocked(setDefaultProvider).mockResolvedValue({ providers: [], default_model: 'new' })
  const view = await mountWithProviders(<><Observer /><Observer /></>)
  try {
    expect(listProviders).toHaveBeenCalledTimes(1)
    await act(async () => { view.host.querySelector('button')!.click() })
    await act(async () => { finish({ providers: [], default_model: 'old' }) })
    expect(view.text()).toBe('newnew')
    expect(refreshCapabilities).toHaveBeenCalledOnce()
  } finally {
    await view.unmount()
  }
})
