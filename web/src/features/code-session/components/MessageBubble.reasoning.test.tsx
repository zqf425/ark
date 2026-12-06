// @vitest-environment jsdom
/**
 * The thinking box follows the design: while streaming it shows only the newest
 * three lines, and once settled it collapses to `思考完成 · N 步` with the
 * verbatim text one click away.
 */
import { afterEach, describe, expect, it } from 'vitest'
import type { ThreadItem } from '../../../shared/contracts'
import { installBrowserStubs, mountWithProviders } from '../../../shared/testing/react-harness'
import { ReasoningBlock } from './MessageBubble'

installBrowserStubs()

function reasoning(text: string, status: ThreadItem['status'] = 'completed'): ThreadItem {
  return {
    item_id: '00000000-0000-0000-0000-0000000000r1',
    turn_id: '00000000-0000-0000-0000-0000000000t1',
    kind: 'reasoning',
    status,
    created_at: '2026-11-20T00:00:00Z',
    text
  }
}

describe('ReasoningBlock thinking box', () => {
  afterEach(() => {
    document.body.innerHTML = ''
  })

  it('collapses a settled block to 思考完成 with a step count', async () => {
    const h = await mountWithProviders(<ReasoningBlock item={reasoning('先检查目录结构\n再决定改动范围')} />)
    const box = h.host.querySelector('details.ark-think')!
    expect(box).not.toBeNull()
    expect(box.hasAttribute('open')).toBe(false)
    const summary = box.querySelector('.ark-think__head')!
    expect(summary.textContent).toContain('思考完成')
    expect(summary.textContent).toContain('2 步')
    // The full text is still in the fold body, verbatim.
    expect(h.host.querySelector('.ark-think__body')!.textContent).toBe('先检查目录结构\n再决定改动范围')
  })

  it('shows only the newest three lines while streaming', async () => {
    const h = await mountWithProviders(
      <ReasoningBlock item={reasoning('一\n二\n三\n四\n五', 'streaming')} />
    )
    const box = h.host.querySelector('.ark-think')!
    expect(box.className).toContain('is-live')
    expect(box.textContent).toContain('正在思考')
    const lines = Array.from(h.host.querySelectorAll('.ark-think__line')).map((node) => node.textContent)
    expect(lines).toEqual(['三', '四', '五'])
  })

  it('renders an empty settled block without a body', async () => {
    const h = await mountWithProviders(<ReasoningBlock item={reasoning('')} />)
    expect(h.host.querySelector('.ark-think__head')!.textContent).toContain('0 步')
    expect((h.host.querySelector('.ark-think__body') as HTMLElement).textContent).toBe('')
  })
})
