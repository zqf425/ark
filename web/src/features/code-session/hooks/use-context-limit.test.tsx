// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import type { ProviderContextWindow } from '../../../shared/contracts'

vi.mock('../../providers/api/providers-api', () => ({ getProviderContextWindow: vi.fn() }))
import { getProviderContextWindow } from '../../providers/api/providers-api'

const windowMock = vi.mocked(getProviderContextWindow)

function limits(context?: number, threshold?: number): ProviderContextWindow {
  return {
    model: 'm',
    context_window_tokens: context,
    compaction_threshold_tokens: threshold
  }
}

describe('useContextLimit', () => {
  let harness: ReactHarness | null = null
  // The hook keeps a module-level TTL cache; a fresh import per test keeps
  // that cache from leaking a denominator between cases.
  let useContextLimit: typeof import('./use-context-limit').useContextLimit

  const mountProbe = async (
    providerId: string | null = null,
    model: string | null = null
  ): Promise<ReactHarness> => {
    const Probe = (): JSX.Element => {
      const reading = useContextLimit(providerId, model)
      return <p id="probe">{`${reading.window ?? 'none'}/${reading.threshold ?? 'none'}`}</p>
    }
    return mountWithProviders(<Probe />)
  }

  beforeEach(async () => {
    installBrowserStubs()
    windowMock.mockReset()
    vi.resetModules()
    ;({ useContextLimit } = await import('./use-context-limit'))
  })

  afterEach(async () => {
    await harness?.unmount()
    harness = null
    vi.useRealTimers()
  })

  it('按 (provider, model) 请求有效模型窗口，TTL 到期后重取，失败时保留旧值', async () => {
    // The footer stays mounted across thread switches, so only the interval
    // guarantees a settings change is picked up at all.
    vi.useFakeTimers()
    windowMock.mockResolvedValue(limits(200_000, 100_000))
    harness = await mountProbe('workbuddy', 'deepseek-v4')
    await settle()
    expect(windowMock).toHaveBeenCalledWith('workbuddy', 'deepseek-v4')
    expect(harness.text()).toContain('200000/100000')

    windowMock.mockResolvedValue(limits(400_000, 200_000))
    await vi.advanceTimersByTimeAsync(60_000)
    await settle()
    expect(harness.text()).toContain('400000/200000')

    windowMock.mockRejectedValue(new Error('providers unavailable'))
    await vi.advanceTimersByTimeAsync(60_000)
    await settle()
    expect(harness.text()).toContain('400000/200000')
  })

  it('默认路径省略 provider/model，由路由解析 pin 与 256K 兜底', async () => {
    // A window-less model reports the 256K default the runtime compacts
    // against; the renderer never guesses a denominator itself.
    vi.useFakeTimers()
    windowMock.mockResolvedValue(limits(256_000, 204_800))
    harness = await mountProbe(null, null)
    await settle()
    expect(windowMock).toHaveBeenCalledWith(null, null)
    expect(harness.text()).toContain('256000/204800')
  })

  it('切换生效模型立即重读该模型的窗口，而不是复用上一个模型的分母', async () => {
    // The regression: the meter used to divide by the default entry's window
    // (500K) while the session had switched to a 96K inventory model.
    vi.useFakeTimers()
    windowMock.mockResolvedValue(limits(500_000, 400_000))
    harness = await mountProbe('workbuddy', 'glm-flash')
    await settle()
    expect(harness.text()).toContain('500000/400000')

    windowMock.mockResolvedValue(limits(96_000, 76_800))
    await vi.advanceTimersByTimeAsync(1)
    const next = await mountProbe('workbuddy', 'deepseek-v4')
    await settle()
    expect(next.text()).toContain('96000/76800')
    await next.unmount()
  })

  it('无可用 provider 时上报 null 并隐藏水位，恢复后重新给出分母', async () => {
    vi.useFakeTimers()
    windowMock.mockRejectedValue(new Error('no provider'))
    harness = await mountProbe()
    await settle()
    expect(harness.text()).toContain('none/none')

    windowMock.mockResolvedValue(limits(400_000, 200_000))
    await vi.advanceTimersByTimeAsync(60_000)
    await settle()
    expect(harness.text()).toContain('400000/200000')
  })
})
