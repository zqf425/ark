// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../state/store'
import { ApiError } from '../../../shared/api/client'
import { startTurn } from '../api/turns-api'
import { Composer } from './Composer'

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
const OTHER = '00000000-0000-0000-0000-00000000000b'

describe('Composer turn delivery recovery', () => {
  let harness: ReactHarness | null = null

  beforeEach(() => {
    useCodeSessionStore.setState({
      activeThreadId: THREAD_ID, detailOwner: { threadId: THREAD_ID }, detailStatus: 'ready'
    })
  })

  afterEach(async () => {
    await harness?.unmount()
    harness = null
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  it('does not resend an accepted turn when the HTTP response is lost', async () => {
    vi.useFakeTimers()
    installBrowserStubs()
    useCodeSessionStore.setState({
      drafts: {}, queuedMessages: {}, sendingByThread: {}, commandErrorByThread: {}, streamStatus: 'open', activeTurnId: null
    })
    useCodeSessionStore.getState().queueMessage(THREAD_ID, 'only deliver once')
    vi.mocked(startTurn).mockRejectedValue(new TypeError('response connection lost'))
    harness = await mountWithProviders(<Composer threadId={THREAD_ID} />)
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(1)
    await act(async () => {
      vi.advanceTimersByTime(5_000)
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(startTurn).toHaveBeenCalledTimes(1)
    expect(useCodeSessionStore.getState().queuedMessages[THREAD_ID]).toHaveLength(1)
    const requestId = useCodeSessionStore.getState().queuedMessages[THREAD_ID]![0]!.id
    await harness.render(<Composer key={OTHER} threadId={OTHER} />)
    await harness.render(<Composer key={THREAD_ID} threadId={THREAD_ID} />)
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(1)
    const retry = harness.host.querySelector<HTMLButtonElement>('.ark-composer__retry')
    expect(retry).not.toBeNull()
    await act(async () => retry!.click())
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(2)
    for (const [, body] of vi.mocked(startTurn).mock.calls) expect(body).toMatchObject({ request_id: requestId })
  })

  it('waits for both the selected thread detail and its open stream before draining', async () => {
    installBrowserStubs()
    useCodeSessionStore.setState({
      drafts: {}, queuedMessages: {}, sendingByThread: {}, commandErrorByThread: {},
      activeThreadId: OTHER, streamStatus: 'open', activeTurnId: null
    })
    useCodeSessionStore.getState().queueMessage(OTHER, 'wait for owner')
    vi.mocked(startTurn).mockResolvedValue({ turn_id: 't2', thread_id: OTHER, state: 'running', started_at: '2026-01-01T00:00:00Z' })
    harness = await mountWithProviders(<Composer threadId={OTHER} />)
    await settle()
    expect(startTurn).not.toHaveBeenCalled()
    await act(async () => { useCodeSessionStore.setState({ detailOwner: { threadId: OTHER }, streamStatus: 'closed' }) })
    expect(startTurn).not.toHaveBeenCalled()
    await act(async () => useCodeSessionStore.getState().setStreamStatus('open'))
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(1)
  })

  it('retries a queued drain after HTTP 409 and does not pause the head', async () => {
    vi.useFakeTimers()
    installBrowserStubs()
    useCodeSessionStore.setState({
      drafts: {}, queuedMessages: {}, sendingByThread: {}, commandErrorByThread: {}, streamStatus: 'open', activeTurnId: null
    })
    useCodeSessionStore.getState().queueMessage(THREAD_ID, 'retry after conflict')
    vi.mocked(startTurn)
      .mockRejectedValueOnce(new ApiError({ code: 'conflict', status: 409, message: 'busy' }))
      .mockResolvedValueOnce({ turn_id: 't1', thread_id: THREAD_ID, state: 'running', started_at: '2026-01-01T00:00:00Z' })
    harness = await mountWithProviders(<Composer threadId={THREAD_ID} />)
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(1)
    expect(useCodeSessionStore.getState().queuedMessages[THREAD_ID]).toHaveLength(1)
    await act(async () => {
      vi.advanceTimersByTime(500)
      await Promise.resolve()
      await Promise.resolve()
    })
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(2)
    expect(useCodeSessionStore.getState().queuedMessages[THREAD_ID] ?? []).toHaveLength(0)
  })

  it('keeps the draft and reports an error when a manual send hits HTTP 409', async () => {
    installBrowserStubs()
    useCodeSessionStore.setState({
      drafts: { [THREAD_ID]: 'keep me' }, queuedMessages: {}, sendingByThread: {},
      commandErrorByThread: {}, streamStatus: 'open', activeTurnId: null
    })
    vi.mocked(startTurn).mockRejectedValue(new ApiError({ code: 'conflict', status: 409, message: 'busy' }))
    harness = await mountWithProviders(<Composer threadId={THREAD_ID} />)
    await settle()
    const input = harness.host.querySelector<HTMLTextAreaElement>('.ark-composer__input')
    if (!input) throw new Error('composer textarea not mounted')
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await Promise.resolve()
    })
    await settle()
    expect(useCodeSessionStore.getState().drafts[THREAD_ID]).toBe('keep me')
    expect(useCodeSessionStore.getState().commandErrorByThread[THREAD_ID]).toBeTruthy()
  })

  it('backs off queued 409 retries and pauses the head after eight failures', async () => {
    vi.useFakeTimers()
    installBrowserStubs()
    useCodeSessionStore.setState({
      drafts: {}, queuedMessages: {}, sendingByThread: {}, commandErrorByThread: {},
      streamStatus: 'open', activeTurnId: null
    })
    useCodeSessionStore.getState().queueMessage(THREAD_ID, 'keep retrying')
    vi.mocked(startTurn).mockRejectedValue(new ApiError({ code: 'conflict', status: 409, message: 'busy' }))
    harness = await mountWithProviders(<Composer threadId={THREAD_ID} />)
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(1)

    const delays = [500, 1_000, 2_000, 4_000, 8_000, 15_000, 15_000, 15_000]
    for (const [index, delay] of delays.entries()) {
      await act(async () => {
        vi.advanceTimersByTime(delay - 1)
        await Promise.resolve()
      })
      expect(startTurn).toHaveBeenCalledTimes(index + 1)
      await act(async () => {
        vi.advanceTimersByTime(1)
        await Promise.resolve()
        await Promise.resolve()
      })
      await settle()
      expect(startTurn).toHaveBeenCalledTimes(index + 2)
    }

    await act(async () => {
      vi.advanceTimersByTime(30_000)
      await Promise.resolve()
    })
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(9)
    expect(useCodeSessionStore.getState().queuedMessages[THREAD_ID]).toHaveLength(1)
    await harness.render(<Composer key={OTHER} threadId={OTHER} />)
    await harness.render(<Composer key={THREAD_ID} threadId={THREAD_ID} />)
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(9)
  })
})
