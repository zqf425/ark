import { ApiError } from '../../shared/api/client'
import type { Translator } from '../../shared/api/error-describe'
import type { CodeRunSummary, PluginAppView } from '../../shared/contracts'
import { copyText } from '../../shared/ui'
import { cancelAction, cancelReads, checkApp, codeRun, readSource, runAction, watchAction } from './api/apps-api'
import { exportFile, exportName, privateStorage, textBytes } from './local-actions'

export type CodePrompt = { kind: 'create'; ticket: string; intake: string } | { kind: 'open'; id: string }

type UI = {
  code: (prompt: CodePrompt) => Promise<CodeRunSummary | null>
  t: Translator
  ask: (title: string, detail: string) => Promise<boolean>
  onRunning: (running: boolean) => void
  onInactive: () => void
  onReady: () => void
  onError: (reason: 'isolation' | 'script' | 'channel') => void
}

type Args = Record<string, unknown>

class Rejected extends Error {
  constructor(readonly code: string, message: string) {
    super(message)
  }
}

function denied(t: Translator): Rejected {
  return new Rejected('denied', t('apps.noAccess'))
}

function requirePermission(view: PluginAppView, permission: string, t: Translator): void {
  if (!view.permissions.includes(permission)) throw denied(t)
}

function validatedUrl(value: unknown): string {
  if (typeof value !== 'string' || value.length > 2048) throw new TypeError()
  const url = new URL(value)
  if (url.protocol !== 'https:' || url.port || url.username || url.password || url.hash) throw new TypeError()
  return url.href
}

function object(value: unknown): Args {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new TypeError()
  return value as Args
}

type Context = {
  view: PluginAppView
  page: string
  signal: AbortSignal
  ui: UI
  port: MessagePort
}

async function authorize(ctx: Context, title: string, detail: string): Promise<void> {
  if (!await ctx.ui.ask(title, detail)) throw denied(ctx.ui.t)
  ctx.signal.throwIfAborted()
}

// Never spread a run or a detail into a reply. Extra fields may contain host-only data.
function summaryOf(run: CodeRunSummary): CodeRunSummary {
  const { id, ticket, stage, status, revision, task_index, task_count, fixes, max_fixes, updated_at } = run
  return { id, ticket, stage, status, revision, task_index, task_count, fixes, max_fixes, updated_at }
}

async function dispatchCode(ctx: Context, method: string, args: Args) {
  const { view, ui, page, signal } = ctx
  requirePermission(view, 'code.session', ui.t)
  const { instance } = view
  if (method === 'code.list' && !Object.keys(args).length) {
    return (await codeRun(page, { instance, action: 'list' }, signal)).runs.map(summaryOf)
  }
  let prompt: CodePrompt
  if (method === 'code.create') {
    const { ticket, intake } = args
    if (Object.keys(args).length !== 2 || typeof ticket !== 'string' || !/^[A-Za-z0-9_-]{1,64}$/.test(ticket)
      || typeof intake !== 'string' || !intake.trim() || intake.length > 8000 || [...intake].length > 4000) {
      throw new TypeError()
    }
    prompt = { kind: 'create', ticket, intake }
  } else if (method === 'code.open' || method === 'code.pause') {
    const { id } = args
    if (Object.keys(args).length !== 1 || typeof id !== 'string' || !id || id.length > 128) throw new TypeError()
    if (method === 'code.pause') {
      const { detail } = await codeRun(page, { instance, action: 'pause', id }, signal)
      if (detail?.summary.id !== id) throw new TypeError()
      return summaryOf(detail.summary)
    }
    prompt = { kind: 'open', id }
  } else {
    throw denied(ui.t)
  }
  await checkApp(page, instance, signal)
  signal.throwIfAborted()
  const result = await ui.code(prompt)
  return result ? summaryOf(result) : null
}

async function inspect(ctx: Context, args: Args, byUrl: boolean, approved: Set<string>) {
  const { page, signal, view: { instance, plugin_id: plugin }, ui: { t } } = ctx
  requirePermission(ctx.view, 'network.readPublicSources', t)
  if (byUrl) {
    const url = validatedUrl(args.url)
    if (!approved.delete(url)) await authorize(ctx, t('apps.read'), t('apps.readDetail', { plugin, url }))
    return readSource(page, { instance, url }, signal)
  }
  if (typeof args.ref !== 'string' || !args.ref || args.ref.length > 256) throw new TypeError()
  return readSource(page, { instance, source_ref: args.ref }, signal)
}

async function local(ctx: Context, method: string, args: Args) {
  const { view, page, signal, ui: { t } } = ctx
  const plugin = view.plugin_id
  const check = async () => {
    await checkApp(page, view.instance, signal)
    signal.throwIfAborted()
  }
  if (method === 'storage.get' || method === 'storage.set') {
    requirePermission(view, 'storage.private', t)
    await check()
    return privateStorage(plugin, page, args.key, method === 'storage.set', args.value)
  }
  if (method === 'files.export') {
    requirePermission(view, method, t)
    const filename = exportName(args.filename)
    const bytes = textBytes(args.content)
    await authorize(ctx, t('apps.export'), t('apps.exportDetail', { plugin, filename, bytes: bytes.length }))
    await check()
    if (!await exportFile(filename, bytes, check)) throw denied(t)
    return
  }
  if (method === 'clipboard.write' && typeof args.text === 'string') {
    requirePermission(view, method, t)
    const bytes = textBytes(args.text).length
    await authorize(ctx, t('apps.copy'), t('apps.copyDetail', { plugin, bytes }))
    await check()
    if (!await copyText(args.text)) throw denied(t)
    return
  }
  throw denied(t)
}

/** A job ID is a frame-local request number. Server job IDs never come from the bundle. */
function jobs(ctx: Context) {
  const { ui, page, view, signal, port } = ctx
  const { t } = ui
  const approved = new Set<string>()
  let active: { id: number; taskId?: string } | undefined

  async function cancel(id?: unknown) {
    if (!active?.taskId || id !== active.id) throw denied(t)
    await cancelAction(page, view.instance, active.taskId)
  }

  async function run(id: number, args: Args) {
    requirePermission(view, 'agent.run', t)
    const action = args.action
    if (active || typeof action !== 'string' || !view.actions.includes(action)) throw denied(t)
    const input = JSON.stringify(object(args.input ?? {}))
    // Bound the confirmation text and match Session::start's UTF-8 budget.
    if (input.length > 4096 || new TextEncoder().encode(input).byteLength > 8192) {
      throw new Rejected('invalid', t('apps.inputTooLong'))
    }
    if (/[\u202a-\u202e\u2066-\u2069]/.test(input)) throw new TypeError()
    const url = args.fallbackUrl === undefined ? undefined : validatedUrl(args.fallbackUrl)
    if (url) {
      requirePermission(view, 'network.readPublicSources', t)
      if (url.length > 384 || url.includes('?')) throw new TypeError()
    }
    approved.clear()
    active = { id }
    try {
      const fallback = url ? t('apps.runFallback', { url }) + '\n\n' : ''
      await authorize(ctx, t('apps.run'), fallback + t('apps.runDetail', { plugin: view.plugin_id, action, input }))
      if (url) approved.add(url)
      const task = await runAction(page, { instance: view.instance, action, input: JSON.parse(input) }, signal)
      signal.throwIfAborted()
      active.taskId = task.task_id
      ui.onRunning(true)
      const result = await watchAction(page, view.instance, task, signal, (phase) => port.postMessage({ id, phase }))
      if (result.phase === 'inactive') ui.onInactive()
      if (result.phase === 'cancelled') throw new Rejected('cancelled', t('apps.cancelled'))
      if (result.phase !== 'completed') throw new Rejected('failed', result.error || t('apps.requestFailed'))
      return { text: result.text ?? '', sources: result.sources }
    } catch (error) {
      if (!signal.aborted && active.taskId && !(error instanceof Rejected)) {
        void cancel(id).catch(() => undefined)
      }
      throw error
    } finally {
      active = undefined
      if (!signal.aborted) ui.onRunning(false)
    }
  }

  return {
    cancel: () => cancel(active?.id),
    async dispatch(id: number, method: string, args: Args) {
      if (method === 'agent.run') return run(id, args)
      if (method === 'cancel') return cancel(args.job)
      if (method === 'cancelReads') {
        requirePermission(view, 'network.readPublicSources', t)
        approved.clear()
        return cancelReads(page, view.instance)
      }
      if (method === 'inspect' || method === 'inspectUrl') return inspect(ctx, args, method === 'inspectUrl', approved)
      return local(ctx, method, args)
    }
  }
}

function failure(error: unknown, ui: UI) {
  if (error instanceof ApiError) {
    if ([401, 403, 410].includes(error.status) || error.detail === 'app_inactive') ui.onInactive()
    return { code: error.code, error: ui.t('apps.requestFailed') }
  }
  if (error instanceof Rejected) return { code: error.code, error: error.message }
  return { code: 'invalid', error: ui.t(error instanceof TypeError ? 'apps.invalid' : 'apps.requestFailed') }
}

/** Serve a dedicated MessagePort. No global postMessage handler accepts requests. */
export function connectApp(ctx: Context) {
  const { port, signal, ui } = ctx
  const { dispatch, cancel } = jobs(ctx)
  let lastId = 0
  let pending = 0

  port.onmessage = async ({ data }) => {
    if (signal.aborted) return
    if (data?.type === 'ark:ready') return ui.onReady()
    if (data?.type === 'ark:error') return ui.onError(data.reason === 'isolation' ? 'isolation' : 'script')
    const id = data?.id
    if (!Number.isSafeInteger(id) || id <= lastId || typeof data.method !== 'string') return
    lastId = id
    pending++
    try {
      if (pending > 12 && data.method !== 'cancel') throw denied(ui.t)
      const value = data.method.startsWith('code.')
        ? await dispatchCode(ctx, data.method, object(data.args))
        : await dispatch(id, data.method, object(data.args))
      if (!signal.aborted) port.postMessage({ id, value })
    } catch (error) {
      if (!signal.aborted) port.postMessage({ id, ...failure(error, ui) })
    } finally {
      pending--
    }
  }
  port.onmessageerror = () => ui.onError('channel')
  signal.addEventListener('abort', () => port.close(), { once: true })
  return cancel
}
