import { expect, it, vi } from 'vitest'
import type { RuntimeEvent } from '../../../shared/contracts'
import { applyEvent, emptyItemsState } from './items-reducer'

it('keeps the cursor when a newer runtime sends an unknown event', () => {
  const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
  try {
    const state = emptyItemsState()
    const next = applyEvent(state, { kind: 'future_event', seq: 9 } as unknown as RuntimeEvent)
    expect(next.lastSeq).toBe(9)
    expect(next.itemsById).toBe(state.itemsById)
  } finally {
    warn.mockRestore()
  }
})
