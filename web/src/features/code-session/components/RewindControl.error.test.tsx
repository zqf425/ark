// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../state/store'
import { rewindThread } from '../api/rewind-api'
import { Composer } from './Composer'
import { RewindControl } from './RewindControl'

vi.mock('../api/rewind-api', () => ({
  rewindThread: vi.fn()
}))
vi.mock('../api/turns-api', () => ({
  startTurn: vi.fn(), steerTurn: vi.fn(), interruptTurn: vi.fn()
}))
vi.mock('./ComposerRuntimeControls', () => ({
  AutonomyPicker: () => null, WorkspacePicker: () => null, ContextRing: () => null, ModelPicker: () => null
}))
vi.mock('../api/skills-api', () => ({
  listSkills: vi.fn(async () => ({ skills: [] })),
  listThreadSkills: vi.fn(async () => ({
    enabled: true, base_roots: [], extra_roots: [], loaded_extra_roots: [],
    base_skills: [], extra_skills: [], warnings: [], base_validation_errors: []
  })),
  refreshThreadSkills: vi.fn()
}))

const THREAD_ID = '00000000-0000-0000-0000-00000000000a'
const TURN_ID = '00000000-0000-0000-0000-0000000000t1'

describe('RewindControl error banner', () => {
  let harness: ReactHarness | null = null

  afterEach(async () => {
    await harness?.unmount()
    harness = null
    vi.restoreAllMocks()
  })

  it('shows the composer banner when rewind fails', async () => {
    installBrowserStubs()
    useCodeSessionStore.setState({
      drafts: {},
      queuedMessages: {},
      sendingByThread: {},
      commandErrorByThread: {},
      streamStatus: 'open',
      activeTurnId: null
    })
    vi.mocked(rewindThread).mockRejectedValue(new Error('disk full'))
    harness = await mountWithProviders(
      <>
        <RewindControl threadId={THREAD_ID} turnId={TURN_ID} availability="ready" />
        <Composer threadId={THREAD_ID} />
      </>
    )
    await settle()
    const entry = [...harness.host.querySelectorAll('button')].find((button) => button.textContent?.includes('回退') || button.textContent?.toLowerCase().includes('rewind'))
    if (!entry) throw new Error('rewind entry not mounted')
    await act(async () => {
      entry.click()
    })
    const confirm = [...harness.host.querySelectorAll('button')].find((button) =>
      button.textContent?.includes('确认回退') || button.textContent?.toLowerCase().includes('confirm')
    )
    if (!confirm) throw new Error('rewind confirm not mounted')
    await act(async () => {
      confirm.click()
      await Promise.resolve()
    })
    await settle()
    const banner = harness.host.querySelector('.ark-composer__error')
    expect(banner?.textContent).toContain('回退失败')
    expect(useCodeSessionStore.getState().commandErrorByThread[THREAD_ID]).toContain('回退失败')
  })
})
