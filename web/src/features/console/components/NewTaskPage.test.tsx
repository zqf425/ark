// @vitest-environment jsdom
/**
 * The new-task page mounts the session composer with no thread and no mode
 * picker. Its send action is a pending start: create the thread, commit the
 * staged runtime picks, associate the picked attachments and start the first
 * turn — exactly one delivery. A delivered send jumps into the workbench
 * (view switch to `code`) with the new thread already active in the store; a
 * failed create must keep the draft and the attachments so the next attempt
 * still has everything, and the staged workspace rides the create call
 * (server-side validation), not a PATCH after the fact.
 */
import { useLayoutStore } from '../../shell'
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../../code-session/state/store'
import { NEW_TASK_DRAFT_KEY } from '../../code-session/components/Composer'
import { useViewStore } from '../../shell/state/view-slice'
import { ApiError } from '../../../shared/api/client'
import { NewTaskPage } from './NewTaskPage'
import { controlGoal, getPlan } from '../../plans/api/plans-api'

vi.mock('../../plans/api/plans-api', () => ({ controlGoal: vi.fn(), getPlan: vi.fn() }))

vi.mock('../../code-session/api/threads-api', () => ({
  createThread: vi.fn(),
  deleteThread: vi.fn(),
  getThread: vi.fn(),
  updateThread: vi.fn()
}))

vi.mock('../../code-session/api/turns-api', () => ({
  startTurn: vi.fn()
}))

vi.mock('../../code-session/api/attachments-api', () => ({
  uploadAttachment: vi.fn(),
  associateAttachment: vi.fn(),
  fetchAttachmentObjectUrl: vi.fn(async () => 'blob:mock'),
  releaseAttachmentObjectUrl: vi.fn()
}))

vi.mock('../../code-session/components/ComposerRuntimeControls', () => ({
  AutonomyPicker: () => null,
  WorkspacePicker: () => null,
  ContextRing: () => null,
  ModelPicker: () => null
}))

vi.mock('../../code-session/api/skills-api', () => ({
  listSkills: vi.fn(async () => ({ skills: [] })),
  listThreadSkills: vi.fn(async () => ({
    enabled: true,
    base_roots: [],
    extra_roots: [],
    loaded_extra_roots: [],
    base_skills: [],
    extra_skills: [],
    warnings: [],
    base_validation_errors: []
  })),
  refreshThreadSkills: vi.fn()
}))

import {
  createThread,
  deleteThread,
  getThread,
  updateThread
} from '../../code-session/api/threads-api'
import { startTurn } from '../../code-session/api/turns-api'
import { associateAttachment } from '../../code-session/api/attachments-api'

const THREAD = '00000000-0000-0000-0000-0000000000a1'

function input(host: HTMLElement): HTMLTextAreaElement {
  const node = host.querySelector<HTMLTextAreaElement>('.ark-composer__input')
  if (!node) throw new Error('composer textarea not mounted')
  return node
}

async function type(node: HTMLTextAreaElement, text: string): Promise<void> {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
  if (!setter) throw new Error('native value setter unavailable')
  setter.call(node, text)
  node.dispatchEvent(new Event('input', { bubbles: true }))
  await settle()
}

async function pressEnter(node: HTMLTextAreaElement): Promise<void> {
  node.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
  // One settled microtask turn keeps act() calls from overlapping: settle()
  // below owns the rest of the queue fan-out.
  await act(async () => {
    await Promise.resolve()
  })
}

describe('NewTaskPage composer delivery', () => {
  let harness: ReactHarness | null = null
  // The delivery chain (create → PATCH → associate → start → store writes →
  // view switch) resolves across many microtasks after Enter; each helper turn
  // stays inside act via `settle`, but React still logs its own bookkeeping
  // warnings for the store-driven updates. The assertions below are on the
  // final state, so the noise is expected test-only output.
  beforeEach(() => {
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    vi.spyOn(console, 'error').mockImplementation(() => {})
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  beforeEach(() => {
    installBrowserStubs()
    window.sessionStorage.clear()
    useCodeSessionStore.setState({
      drafts: {}, sendingByThread: {}, streamStatus: 'closed', activeTurnId: null, pendingFirstTurn: null, threads: []
    })
    useViewStore.setState({ view: 'new' })
    vi.mocked(createThread).mockReset()
    vi.mocked(deleteThread).mockReset()
    vi.mocked(getThread).mockReset()
    vi.mocked(controlGoal).mockReset()
    vi.mocked(getPlan).mockReset()
    vi.mocked(updateThread).mockReset()
    vi.mocked(startTurn).mockReset()
    vi.mocked(associateAttachment).mockReset()
  })

  afterEach(async () => {
    await harness?.unmount()
    harness = null
  })

  it('the composer renders its full toolbar before any thread exists and no mode cards remain', async () => {
    harness = await mountWithProviders(<NewTaskPage meta={undefined} />)

    // The textarea is live without a thread (the page owns delivery), and the
    // round + trigger (attachment menu) is mounted and enabled.
    const node = input(harness.host)
    expect(node.disabled).toBe(false)
    const plus = harness.host.querySelector<HTMLButtonElement>('.ark-composer__round')
    expect(plus).not.toBeNull()
    expect(plus!.disabled).toBe(false)
    // The send button exists with the page's primary action label.
    const send = harness.host.querySelector<HTMLButtonElement>('.ark-composer__sendbtn')
    expect(send).not.toBeNull()
    expect(send!.getAttribute('aria-label')).toBe('开始任务')
    // The Code/Plan/Review mode cards are gone from the page.
    expect(harness.host.querySelector('.console-new__modes')).toBeNull()
  })

  it('starts a new thread with one Goal request and opens its plan', async () => {
    vi.mocked(createThread).mockResolvedValue({
      thread_id: THREAD, title: 'Goal', created_at: new Date().toISOString(),
      updated_at: new Date().toISOString(), archived: false, running: false, children_active: false
    })
    harness = await mountWithProviders(<NewTaskPage />)
    const node = input(harness.host)
    await type(node, '/goal pause')
    await pressEnter(node)
    expect(createThread).not.toHaveBeenCalled()
    expect(node.value).toBe('/goal pause')
    await type(node, '/goal verify the API')
    await pressEnter(node)
    await settle()
    expect(controlGoal).toHaveBeenCalledWith(THREAD, { action: 'start', goal: 'verify the API' })
    expect(startTurn).not.toHaveBeenCalled()
    expect(useCodeSessionStore.getState().activeThreadId).toBe(THREAD)
    expect(useLayoutStore.getState()).toMatchObject({ activePanel: 'plan', rightCollapsed: false })
    expect(useViewStore.getState().view).toBe('code')
  })

  it('Enter creates the thread, starts the first turn and lands on the canvas', async () => {
    vi.mocked(createThread).mockResolvedValue({
      thread_id: THREAD,
      title: '新会话',
      created_at: new Date().toISOString(),
      updated_at: new Date().toISOString(),
      archived: false,
      running: false,
      children_active: false
    })
    vi.mocked(startTurn).mockResolvedValue({
      thread_id: THREAD,
      turn_id: '00000000-0000-0000-0000-0000000000t1',
      state: 'running',
      started_at: new Date().toISOString()
    })

    harness = await mountWithProviders(<NewTaskPage meta={undefined} />)
    const node = input(harness.host)
    await type(node, '把工具超时重试收敛到 ark-agent')
    // The delivery runs create → PATCH → associate → start; keep the chain
    // inside act so the interleaved state updates stay wrapped.
    await pressEnter(node)
    await settle()

    expect(createThread).toHaveBeenCalledTimes(1)
    expect(startTurn).toHaveBeenCalledWith(THREAD, {
      text: '把工具超时重试收敛到 ark-agent', attachment_ids: [], request_id: expect.stringMatching(/^[\da-f-]{36}$/)
    })
    expect(useCodeSessionStore.getState().activeThreadId).toBe(THREAD)
    // The delivered draft is pruned; nothing is left for a phantom resend.
    expect(useCodeSessionStore.getState().drafts[NEW_TASK_DRAFT_KEY]).toBeUndefined()
    // The send jumps into the workbench: the shell's scene switches to `code`
    // with the new thread already active, opening it in the session list.
    expect(useViewStore.getState().view).toBe('code')
    // No staged overrides → no runtime PATCH.
    expect(updateThread).not.toHaveBeenCalled()
  })

  it('coalesces duplicate submits in the same event window into one create/start', async () => {
    let resolveCreate!: (value: unknown) => void
    vi.mocked(createThread).mockReturnValue(new Promise((resolve) => { resolveCreate = resolve }) as never)
    vi.mocked(startTurn).mockResolvedValue({
      thread_id: THREAD,
      turn_id: '00000000-0000-0000-0000-0000000000t1',
      state: 'running',
      started_at: new Date().toISOString()
    })
    harness = await mountWithProviders(<NewTaskPage meta={undefined} />)
    const node = input(harness.host)
    await type(node, '只能创建一次')
    await act(async () => {
      node.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      node.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await Promise.resolve()
    })
    expect(createThread).toHaveBeenCalledTimes(1)
    await act(async () => {
      resolveCreate({
        thread_id: THREAD, title: '新会话', created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(), archived: false, running: false, children_active: false
      })
      await Promise.resolve()
    })
    await settle()
    expect(startTurn).toHaveBeenCalledTimes(1)
  })

  it('a failed create keeps the draft so the next attempt still has it', async () => {
    vi.mocked(createThread).mockRejectedValue(new Error('boom'))

    harness = await mountWithProviders(<NewTaskPage meta={undefined} />)
    const node = input(harness.host)
    await type(node, '不能丢的草稿')
    // The rejected create routes through the component's own catch (toast +
    // redelivery state); one extra act turn keeps React's bookkeeping wrapped.
    await pressEnter(node)
    await settle()

    expect(startTurn).not.toHaveBeenCalled()
    expect(useCodeSessionStore.getState().drafts[NEW_TASK_DRAFT_KEY]).toBe('不能丢的草稿')
    // A failed delivery never switches the scene: the user stays on the
    // new-task page with draft and picks intact for the next attempt.
    expect(useViewStore.getState().view).toBe('new')
  })

  const created = {
    thread_id: THREAD, title: 'task', created_at: '2026-12-28T00:00:00Z', updated_at: '2026-12-28T00:00:00Z',
    archived: false, running: false, children_active: false
  }
  const detail = {
    summary: created, runtime: {}, items: [], child_ids: [], child_completions: [], attachment_ids: [],
    runtime_snapshot: { pending_approvals: [], pending_user_inputs: [] }
  }

  async function submit(text: string) {
    vi.mocked(createThread).mockResolvedValue(created)
    harness = await mountWithProviders(<NewTaskPage />)
    const node = input(harness.host)
    await type(node, text)
    await pressEnter(node)
    await settle()
    return node
  }

  it('ends voice before the first POST when thread preparation is still in flight', async () => {
    let complete!: (thread: typeof created) => void
    vi.mocked(createThread).mockReturnValueOnce(new Promise((resolve) => { complete = resolve }))
    vi.stubGlobal('__TAURI_INTERNALS__', { invoke: async (cmd: string) =>
      cmd === 'dictation_supported' ? true : cmd === 'dictation_start' ? '这句先不发' : null })
    try {
      harness = await mountWithProviders(<NewTaskPage />)
      const button = harness.host.querySelector<HTMLButtonElement>('.ark-composer__voice')!
      await act(async () => { button.click() })
      expect(createThread).toHaveBeenCalledTimes(1)
      await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })) })
      await act(async () => { complete(created) })
      expect(startTurn).not.toHaveBeenCalled()
      expect(deleteThread).not.toHaveBeenCalled()
      expect(input(harness.host).value).toBe('这句先不发')
      expect(useViewStore.getState().view).toBe('new')
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('does not navigate away from a later scene when a delayed start succeeds', async () => {
    let complete!: (turn: Awaited<ReturnType<typeof startTurn>>) => void
    vi.mocked(startTurn).mockReturnValueOnce(new Promise((resolve) => { complete = resolve }))
    await submit('slow')
    await harness!.unmount()
    harness = null
    useViewStore.setState({ view: 'settings' })
    useCodeSessionStore.getState().setActiveThread('other')
    await act(async () => complete({
      thread_id: THREAD, turn_id: 't', state: 'running', started_at: created.created_at
    }))
    expect(useViewStore.getState().view).toBe('settings')
    expect(useCodeSessionStore.getState().activeThreadId).toBe('other')
    expect(useCodeSessionStore.getState().drafts[NEW_TASK_DRAFT_KEY]).toBeUndefined()
  })

  it.each(['sensitive text', '/goal sensitive text'])('restores only the original target for read-only checks after a reload: %s', async (text) => {
    vi.mocked(getThread).mockResolvedValue(detail)
    vi.mocked(getPlan).mockResolvedValue({ todos: [] })
    vi.mocked(startTurn).mockRejectedValue(new TypeError('lost'))
    vi.mocked(controlGoal).mockRejectedValue(new TypeError('lost'))
    await submit(text)
    await harness!.unmount()
    harness = null
    const marker = JSON.stringify(window.sessionStorage)
    expect(marker).toContain(THREAD)
    expect(marker).not.toContain('sensitive')
    useCodeSessionStore.setState({ drafts: {}, pendingFirstTurn: null })
    useCodeSessionStore.getState().hydrateDrafts()
    harness = await mountWithProviders(<NewTaskPage />)
    const node = input(harness.host)
    expect(node.value).toBe(text)
    vi.mocked(getPlan).mockClear()
    await pressEnter(node)
    expect(getPlan).toHaveBeenCalledTimes(text.startsWith('/goal') ? 1 : 0)
    expect(createThread).toHaveBeenCalledTimes(1)
    expect(vi.mocked(startTurn).mock.calls.length + vi.mocked(controlGoal).mock.calls.length).toBe(1)
    expect(harness.host.querySelector('input[type=checkbox]')).toBeNull()
    act(() => harness!.host.querySelectorAll<HTMLButtonElement>('.console-new__pending button')[1]!.click())
    expect(JSON.stringify(window.sessionStorage)).not.toContain(THREAD)
    expect(node.value).toBe(text)
  })

  it('records the target before dispatch and releases the marker after success', async () => {
    let marker = ''
    vi.mocked(startTurn).mockImplementationOnce(async () => {
      marker = JSON.stringify(window.sessionStorage)
      return { thread_id: THREAD, turn_id: 't', state: 'running', started_at: created.created_at }
    })
    await submit('first')
    expect(marker).toContain(THREAD)
    expect(JSON.stringify(window.sessionStorage)).not.toContain(THREAD)
  })

  it.each([
    ['lost', new TypeError('lost')],
    ['busy', new ApiError({ status: 409, code: 'conflict', message: 'busy' })],
    ['failed', new ApiError({ status: 503, code: 'runtime_unavailable', message: 'failed' })]
  ])('retains a dispatched thread and its draft on %s', async (_, error) => {
    vi.mocked(getThread).mockResolvedValue({ ...detail, runtime_snapshot: {
      ...detail.runtime_snapshot, active_turn: {
        turn_id: 'active', thread_id: THREAD, state: 'running', started_at: created.created_at
      }
    } })
    vi.mocked(startTurn).mockRejectedValue(error)
    const node = await submit('preserve me')
    expect(deleteThread).not.toHaveBeenCalled()
    expect(getThread).toHaveBeenCalled()
    expect(node.value).toBe('preserve me')
    expect(useCodeSessionStore.getState().threads[0]?.thread_id).toBe(THREAD)
    expect(useViewStore.getState().view).toBe('new')
    await pressEnter(node)
    expect(createThread).toHaveBeenCalledTimes(1)
    expect(startTurn).toHaveBeenCalledTimes(1)
  })

  it('treats an already finished first turn as history even without a running turn', async () => {
    vi.mocked(getThread).mockResolvedValue({ ...detail, items: [{
      item_id: 'i', turn_id: 't', kind: 'user_message', status: 'completed', created_at: created.created_at, text: 'x'
    }] })
    vi.mocked(startTurn).mockRejectedValue(new TypeError('lost'))
    const node = await submit('x')
    await pressEnter(node)
    expect(deleteThread).not.toHaveBeenCalled()
    expect(startTurn).toHaveBeenCalledTimes(1)
    expect(useCodeSessionStore.getState().pendingFirstTurn?.status).toBe('recorded')
  })

  it('does not retry when the server disappears during the check or already has history after restart', async () => {
    vi.mocked(getThread).mockResolvedValueOnce(detail).mockRejectedValueOnce(new TypeError('restarting'))
      .mockResolvedValue({ ...detail, items: [{
        item_id: 'i', turn_id: 't', kind: 'user_message', status: 'completed', created_at: created.created_at, text: 'x'
      }] })
    vi.mocked(startTurn).mockRejectedValue(new TypeError('lost'))
    const node = await submit('x')
    act(() => harness!.host.querySelector<HTMLInputElement>('input[type=checkbox]')!.click())
    await pressEnter(node)
    expect(useCodeSessionStore.getState().pendingFirstTurn?.status).toBe('unknown')
    await pressEnter(node)
    expect(useCodeSessionStore.getState().pendingFirstTurn?.status).toBe('recorded')
    expect(createThread).toHaveBeenCalledTimes(1)
    expect(startTurn).toHaveBeenCalledTimes(1)
    expect(deleteThread).not.toHaveBeenCalled()
  })

  it('requires confirmation, unchanged input and an empty original thread before reusing a receipt', async () => {
    vi.mocked(getThread).mockResolvedValue(detail)
    vi.mocked(startTurn).mockRejectedValueOnce(new TypeError('lost'))
    const node = await submit('same')
    await pressEnter(node)
    expect(startTurn).toHaveBeenCalledTimes(1)
    await type(node, 'changed')
    const check = () => harness!.host.querySelector<HTMLInputElement>('input[type=checkbox]')!
    act(() => check().click())
    await pressEnter(node)
    expect(startTurn).toHaveBeenCalledTimes(1)
    await type(node, 'same')
    act(() => check().click())
    await pressEnter(node)
    expect(createThread).toHaveBeenCalledTimes(1)
    expect(startTurn).toHaveBeenCalledTimes(2)
    expect(vi.mocked(startTurn).mock.calls[0]?.[1].request_id).toBeTruthy()
    expect(vi.mocked(startTurn).mock.calls[1]).toEqual(vi.mocked(startTurn).mock.calls[0])
    expect(node.value).toBe('')
  })

  it('keeps the thread when a goal response is lost and checks its plan without sending a turn', async () => {
    vi.mocked(getThread).mockResolvedValue(detail)
    vi.mocked(controlGoal).mockRejectedValue(new TypeError('lost'))
    vi.mocked(getPlan).mockResolvedValue({ todos: [], goal: 'run', goal_run: { turns: 1, max_turns: 8, status: 'completed' } })
    const node = await submit('/goal run')
    await pressEnter(node)
    expect(getPlan).toHaveBeenCalled()
    expect(deleteThread).not.toHaveBeenCalled()
    expect(startTurn).not.toHaveBeenCalled()
    expect(controlGoal).toHaveBeenCalledTimes(1)
    expect(node.value).toBe('/goal run')
    expect(useCodeSessionStore.getState().pendingFirstTurn?.status).toBe('recorded')
  })

  it('a picked attachment is associated after the thread exists and rides the turn', async () => {
    vi.mocked(createThread).mockResolvedValue({
      thread_id: THREAD,
      title: '新会话',
      created_at: new Date().toISOString(),
      updated_at: new Date().toISOString(),
      archived: false,
      running: false,
      children_active: false
    })
    vi.mocked(startTurn).mockResolvedValue({
      thread_id: THREAD,
      turn_id: '00000000-0000-0000-0000-0000000000t2',
      state: 'running',
      started_at: new Date().toISOString()
    })
    vi.mocked(associateAttachment).mockResolvedValue(undefined)
    const { uploadAttachment } = await import('../../code-session/api/attachments-api')
    vi.mocked(uploadAttachment).mockResolvedValue({
      attachment: {
        id: '00000000-0000-0000-0000-0000000000p1',
        original_filename: 'pic.png',
        byte_size: 4,
        created_at: new Date().toISOString(),
        sha256: ''
      }
    })

    harness = await mountWithProviders(<NewTaskPage meta={undefined} />)
    // The composer is editable before any thread exists; the file input is live.
    const fileInput = harness.host.querySelector<HTMLInputElement>('input[type="file"]')
    expect(fileInput).not.toBeNull()
    const file = new File(['data'], 'pic.png', { type: 'image/png' })
    Object.defineProperty(fileInput, 'files', { value: [file], configurable: true })
    await act(async () => {
      fileInput!.dispatchEvent(new Event('change', { bubbles: true }))
      await Promise.resolve()
      await Promise.resolve()
    })
    await settle()
    await act(async () => {})

    expect(harness.host.querySelector('.ark-composer__attachments .ark-thumb--image')).not.toBeNull()

    const node = input(harness.host)
    await type(node, '看看这张截图')
    vi.mocked(associateAttachment).mockRejectedValueOnce(new TypeError('setup failed'))
    await pressEnter(node)
    await settle()
    expect(startTurn).not.toHaveBeenCalled()
    expect(deleteThread).not.toHaveBeenCalled()
    expect(node.value).toBe('看看这张截图')
    expect(useCodeSessionStore.getState().threads[0]?.thread_id).toBe(THREAD)
    await pressEnter(node)
    await settle()

    expect(associateAttachment).toHaveBeenCalledWith(THREAD, '00000000-0000-0000-0000-0000000000p1')
    expect(startTurn).toHaveBeenCalledWith(THREAD, {
      text: '看看这张截图',
      attachment_ids: ['00000000-0000-0000-0000-0000000000p1'],
      request_id: expect.any(String)
    })
  })
})
