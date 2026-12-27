// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, type ReactHarness } from '../../../shared/testing/react-harness'
import type { ProviderModelCatalogResponse } from '../../../shared/contracts'
import { ProviderForm } from './ProviderForm'
import { emptyDraft } from './ProviderDraft'

let harness: ReactHarness
afterEach(async () => harness?.unmount())

it('ignores a stale catalog even after changing the connection back to the original address', async () => {
  installBrowserStubs()
  const draft = { ...emptyDraft(), id: 'test', api_key: 'mock', base_url: 'https://a.example/v1' }
  let resolve!: (response: ProviderModelCatalogResponse) => void
  const onDiscover = vi.fn(() => new Promise<ProviderModelCatalogResponse>((done) => { resolve = done }))
  harness = await mountWithProviders(
    <ProviderForm initial={draft} editing={false} catalogBusy={false} busy={false}
      onDiscover={onDiscover} onTest={vi.fn()} onCancel={vi.fn()} onSubmit={vi.fn()} />
  )
  const query = harness.host.querySelector<HTMLButtonElement>('.ark-card__foot button:last-child')!
  await act(async () => query.click())
  expect(onDiscover).toHaveBeenCalledTimes(1)
  const input = harness.host.querySelector<HTMLInputElement>('#provider-base-url')!
  for (const url of ['https://b.example/v1', draft.base_url]) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, url)
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })
  }
  await act(async () => resolve({ models: [{ id: 'a-only' }] }))
  expect(document.querySelector('[role=dialog]')).toBeNull()
  expect(harness.text()).not.toContain('a-only')
  await act(async () => query.click())
  await act(async () => resolve({ models: [{ id: 'fresh' }] }))
  expect(document.body.textContent).toContain('fresh')
})
