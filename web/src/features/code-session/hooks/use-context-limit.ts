import { useEffect, useState } from 'react'
import { getProviderContextWindow } from '../../settings/api/providers-api'

/** How long a fetched reading may serve as the meter's denominators. */
const CACHE_TTL_MS = 60_000

/** Module-level cache with a TTL: the provider table can change in settings. */
let cache: { key: string; reading: ContextReading | null; at: number } | null = null

/**
 * What the context meter displays, both served by
 * `GET /v1/runtime/providers/context-window` for the *effective model* — the
 * same `(provider, model)` pair a turn resolves, so the meter divides by the
 * number the runtime compacts against:
 *
 * - `window` (`context_window_tokens`): the context window the runtime
 *   compacts against — the model's inventory row, the entry-level declared
 *   window, or the 256K default. The meter's denominator: "X / 96K" means
 *   X of this model's real window.
 * - `threshold` (`compaction_threshold_tokens`): the point the runtime folds
 *   the prefix at (80% of the usable window, output reserved). Drawn as a
 *   tick on the meter and used for the warning tone.
 *
 * Both are `null` only when no provider resolves at all (or the route answers
 * 404): the meter hides instead of dividing by a guessed denominator.
 *
 * The footer stays mounted across thread switches, so a one-shot fetch could
 * serve a stale reading forever. The cache key is therefore the resolved
 * `(providerId, model)` pair, the value expires after `CACHE_TTL_MS`, and the
 * hook re-fetches on a matching interval; a failed refresh keeps the previous
 * reading for that same pair.
 */
export type ContextReading = {
  /** Declared-or-default context window, the meter's denominator. */
  window: number | null
  /** Derived compaction point, the warning line inside the window. */
  threshold: number | null
}

/**
 * The effective model a turn would use, normalized for cache-keying and the
 * query string. An override pair wins; without one the route resolves the
 * pinned default model, so the key stays the empty pair.
 */
function keyOf(providerId: string | null, model: string | null): string {
  return `${providerId ?? ''}\u0000${model ?? ''}`
}

export function useContextLimit(
  providerId: string | null,
  model: string | null
): ContextReading {
  const key = keyOf(providerId, model)
  const [reading, setReading] = useState<ContextReading | null>(
    cache?.key === key ? (cache.reading ?? null) : null
  )

  useEffect(() => {
    let cancelled = false
    const refresh = (): void => {
      if (cache && cache.key === key && Date.now() - cache.at < CACHE_TTL_MS) return
      void getProviderContextWindow(providerId, model)
        .then((response) => {
          if (cancelled) return
          cache = {
            key,
            reading: {
              window: response.context_window_tokens ?? null,
              threshold: response.compaction_threshold_tokens ?? null
            },
            at: Date.now()
          }
          setReading(cache.reading)
        })
        .catch(() => {})
    }
    refresh()
    const timer = setInterval(refresh, CACHE_TTL_MS)
    return () => {
      cancelled = true
      clearInterval(timer)
    }
    // The pair is the identity: switching threads re-reads that model's limits.
  }, [key, providerId, model])

  return reading ?? { window: null, threshold: null }
}
