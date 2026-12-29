import { beforeEach, describe, expect, it, vi } from 'vitest'
import { del, post } from '../../../shared/api/client'
import { previewPluginUpgrade, uninstallPlugin, upgradePlugin } from './runtime-plugins-api'

vi.mock('../../../shared/api/client', () => ({ del: vi.fn(), post: vi.fn() }))

describe('plugin package lifecycle requests', () => {
  beforeEach(() => { vi.clearAllMocks() })

  it('sends the source only for preview and forwards the reviewed ticket on commit', async () => {
    const signal = new AbortController().signal
    await previewPluginUpgrade('test.app', 'D:/new', signal)
    expect(post).toHaveBeenCalledWith('/v1/runtime/plugins/test.app/upgrade/preview', { source_path: 'D:/new' }, { signal })
    const request = { ticket: 'one-time', confirm: 'reinstall' as const, accept_permissions: true }
    await upgradePlugin('test.app', request)
    expect(post).toHaveBeenLastCalledWith('/v1/runtime/plugins/test.app/upgrade', request)
  })

  it('defaults to retention and opts in to deletion only on an explicit true', async () => {
    await uninstallPlugin('test.app')
    expect(del).toHaveBeenCalledWith('/v1/runtime/plugins/test.app', { query: { delete_data: false } })
    await uninstallPlugin('test.app', true)
    expect(del).toHaveBeenLastCalledWith('/v1/runtime/plugins/test.app', { query: { delete_data: true } })
  })
})
