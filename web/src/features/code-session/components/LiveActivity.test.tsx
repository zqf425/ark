// @vitest-environment jsdom
/**
 * The attention row at the stream bottom mirrors the newest streaming item.
 * A reasoning item shows only its status line (`思考中` + elapsed) until the
 * user expands it: the in-flight thought text must not be rendered by default.
 */
import { act } from 'react'
import { afterEach, describe, expect, it } from 'vitest'
import type { ThreadItem, TurnId } from '../../../shared/contracts'
import { installBrowserStubs, mountWithProviders } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../state/store'
import { LiveActivity } from './LiveActivity'

installBrowserStubs()

const TURN = '00000000-0000-0000-0000-0000000000t1' as TurnId

function seedReasoning(text: string): void {
  const item: ThreadItem = {
    item_id: '00000000-0000-0000-0000-0000000000r1',
    turn_id: TURN,
    kind: 'reasoning',
    status: 'streaming',
    created_at: new Date().toISOString(),
    text
  }
  useCodeSessionStore.getState().resetItems()
  useCodeSessionStore.getState().seedItems(
    '00000000-0000-0000-0000-00000000000a',
    [item],
    1,
    {
      active_turn: { turn_id: TURN, state: 'running' },
      pending_approvals: [],
      pending_user_inputs: []
    } as never
  )
  useCodeSessionStore.setState({ activeTurnId: TURN, turnState: { [TURN]: 'running' } })
}

async function click(node: HTMLElement): Promise<void> {
  await act(async () => {
    node.click()
    await Promise.resolve()
  })
}

describe('LiveActivity reasoning row', () => {
  afterEach(() => {
    useCodeSessionStore.getState().resetItems()
    document.body.innerHTML = ''
  })

  it('shows 思考中 without the trail until expanded', async () => {
    seedReasoning('正在梳理依赖关系')
    const h = await mountWithProviders(<LiveActivity />)
    const toggle = h.host.querySelector<HTMLButtonElement>('.ark-liveactivity__toggle')!
    expect(toggle).not.toBeNull()
    expect(toggle.getAttribute('aria-expanded')).toBe('false')
    expect(toggle.textContent).toContain('思考中')
    expect(h.host.querySelector('.ark-liveactivity__trail')).toBeNull()
    expect(h.text()).not.toContain('正在梳理依赖关系')

    await click(toggle)

    expect(toggle.getAttribute('aria-expanded')).toBe('true')
    expect(h.host.querySelector('.ark-liveactivity__trail')!.textContent).toBe('正在梳理依赖关系')
    await h.unmount()
  })

  it('renders nothing for a settled turn', async () => {
    seedReasoning('思考')
    useCodeSessionStore.setState({ turnState: { [TURN]: 'completed' } })
    const h = await mountWithProviders(<LiveActivity />)
    expect(h.host.querySelector('.ark-liveactivity')).toBeNull()
    await h.unmount()
  })
})
