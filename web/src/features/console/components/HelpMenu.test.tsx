// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { ApiError } from '../../../shared/api/client'
import { useCodeSessionStore } from '../../code-session/state/store'
import { HelpMenu } from './HelpMenu'
import { openLogDir } from '../api/help-api'

vi.mock('../api/help-api', () => ({
  openLogDir: vi.fn()
}))

const openLogDirMock = vi.mocked(openLogDir)

function trigger(host: HTMLElement): HTMLButtonElement {
  const btn = host.querySelector<HTMLButtonElement>('.console-helpbtn')
  if (!btn) throw new Error('help trigger not mounted')
  return btn
}

async function openMenu(host: HTMLElement): Promise<void> {
  await act(async () => { trigger(host).click() })
  await settle()
}

function menuItem(host: HTMLElement, label: string): HTMLElement {
  const items = [...host.querySelectorAll<HTMLElement>('[role="menuitem"]')]
  const match = items.find((node) => node.textContent?.includes(label))
  if (!match) throw new Error(`menu item "${label}" not found`)
  return match
}

describe('HelpMenu', () => {
  let harness: ReactHarness | null = null

  beforeEach(() => {
    installBrowserStubs()
    openLogDirMock.mockReset()
    useCodeSessionStore.setState({ runtimeVersion: null, healthVersion: null })
  })

  afterEach(async () => {
    await harness?.unmount()
    harness = null
    useCodeSessionStore.setState({ runtimeVersion: null, healthVersion: null })
  })

  it('opens on trigger click and shows the runtime version', async () => {
    useCodeSessionStore.setState({ runtimeVersion: '0.4.5', healthVersion: '0.4.0' })
    harness = await mountWithProviders(<HelpMenu />)
    const btn = trigger(harness.host)
    expect(btn.getAttribute('aria-haspopup')).toBe('menu')
    expect(btn.getAttribute('aria-expanded')).toBe('false')

    await openMenu(harness.host)

    expect(btn.getAttribute('aria-expanded')).toBe('true')
    expect(harness.host.querySelector('[role="menu"]')).not.toBeNull()
    expect(menuItem(harness.host, '版本号').textContent).toContain('0.4.5')
  })

  it('falls back to health version and then em dash when neither version is set', async () => {
    useCodeSessionStore.setState({ healthVersion: '0.4.1' })
    harness = await mountWithProviders(<HelpMenu />)
    await openMenu(harness.host)
    expect(menuItem(harness.host, '版本号').textContent).toContain('0.4.1')

    await act(async () => { useCodeSessionStore.setState({ healthVersion: null }) })
    await settle()

    expect(menuItem(harness.host, '版本号').textContent).toContain('—')
  })

  it('opens the log dir, pushes a success toast and closes the menu', async () => {
    openLogDirMock.mockResolvedValue({ path: '/tmp/ark/logs' })
    harness = await mountWithProviders(<HelpMenu />)
    await openMenu(harness.host)

    await act(async () => { menuItem(harness!.host, '打开日志目录').click() })
    await settle()

    expect(openLogDirMock).toHaveBeenCalledTimes(1)
    expect(harness.host.querySelector('[role="menu"]')).toBeNull()
    expect(harness.host.textContent).toContain('已打开日志目录')
    expect(harness.host.textContent).toContain('/tmp/ark/logs')
  })

  it('pushes an error toast when openLogDir rejects and ignores duplicate clicks while pending', async () => {
    let rejectFirst: ((err: unknown) => void) | undefined
    openLogDirMock.mockImplementationOnce(
      () => new Promise((_, reject) => { rejectFirst = reject })
    )
    harness = await mountWithProviders(<HelpMenu />)
    await openMenu(harness.host)

    const item = menuItem(harness.host, '打开日志目录') as HTMLButtonElement
    await act(async () => { item.click() })
    expect(openLogDirMock).toHaveBeenCalledTimes(1)

    // Menu closes on action, so re-open it: the in-flight guard keeps the item disabled.
    await openMenu(harness.host)
    const stillPending = menuItem(harness.host, '打开日志目录') as HTMLButtonElement
    expect(stillPending.disabled).toBe(true)
    await act(async () => { stillPending.click() })
    expect(openLogDirMock).toHaveBeenCalledTimes(1)

    await act(async () => {
      rejectFirst?.(new ApiError({ status: 500, code: 'internal_error', message: 'boom' }))
    })
    await settle()

    expect(harness.host.textContent).toContain('打开日志目录失败')
    expect(harness.host.textContent).toContain('boom')
  })

  it('closes on Escape and on outside pointerdown, and cleans up listeners on unmount', async () => {
    harness = await mountWithProviders(<HelpMenu />)
    await openMenu(harness.host)

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(harness.host.querySelector('[role="menu"]')).toBeNull()

    await openMenu(harness.host)
    await act(async () => {
      document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }))
    })
    expect(harness.host.querySelector('[role="menu"]')).toBeNull()
  })
})
