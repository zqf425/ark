import { describe, expect, it } from 'vitest'
import type { ContextUsage } from '../../../shared/contracts'
import { CONTEXT_CATEGORY_ORDER, contextStructure } from './context-structure'

const CONTEXT: ContextUsage = {
  estimated_prompt_tokens: 100,
  system_tokens: 20,
  tool_tokens: 50,
  message_tokens: 25,
  other_tokens: 5
}

describe('contextStructure', () => {
  it('maps runtime estimate buckets into stable render order', () => {
    const structure = contextStructure(CONTEXT)
    expect(structure.totalTokens).toBe(100)
    expect(structure.segments.map((segment) => segment.key)).toEqual(CONTEXT_CATEGORY_ORDER)
    expect(structure.segments.map((segment) => segment.tokens)).toEqual([50, 20, 25, 5])
  })

  it('computes shares of the estimated request that sum to one', () => {
    const structure = contextStructure(CONTEXT)
    expect(structure.segments.reduce((total, segment) => total + segment.ratio, 0)).toBeCloseTo(1)
    expect(structure.segments.find((segment) => segment.key === 'tools')?.ratio).toBe(0.5)
  })

  it('stays empty when the runtime has no estimate', () => {
    const structure = contextStructure(null)
    expect(structure.totalTokens).toBe(0)
    expect(structure.segments.every((segment) => segment.tokens === 0 && segment.ratio === 0)).toBe(true)
  })
})
