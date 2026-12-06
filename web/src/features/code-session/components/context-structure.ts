/** Presentation projection of the runtime's request-context estimate. */
import type { ContextUsage } from '../../../shared/contracts'

export type ContextCategoryKey = 'tools' | 'system' | 'messages' | 'other'

export type ContextSegment = {
  key: ContextCategoryKey
  tokens: number
  /** Share of the estimated request, not a share of the model window. */
  ratio: number
}

export type ContextStructure = {
  segments: ContextSegment[]
  totalTokens: number
}

/** Reference order: tools, system, messages, then framing and images. */
export const CONTEXT_CATEGORY_ORDER: readonly ContextCategoryKey[] = [
  'tools',
  'system',
  'messages',
  'other'
]

/**
 * The Rust estimator owns all token arithmetic. This function only maps its
 * mutually exclusive buckets into render order and percentages.
 */
export function contextStructure(context: ContextUsage | null): ContextStructure {
  const values: Record<ContextCategoryKey, number> = {
    tools: context?.tool_tokens ?? 0,
    system: context?.system_tokens ?? 0,
    messages: context?.message_tokens ?? 0,
    other: context?.other_tokens ?? 0
  }
  const totalTokens = context?.estimated_prompt_tokens ?? 0
  const segments = CONTEXT_CATEGORY_ORDER.map((key) => ({
    key,
    tokens: values[key],
    ratio: totalTokens > 0 ? values[key] / totalTokens : 0
  }))
  return { segments, totalTokens }
}
