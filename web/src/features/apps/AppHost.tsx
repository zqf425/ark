import { useEffect, useRef, useState } from 'react'
import { removeTokenFromFrameBase } from '../../shared/api/client'
import { describeError } from '../../shared/api/error-describe'
import type { PageSpec, PluginAppView } from '../../shared/contracts'
import { useI18n, type MessageKey } from '../../shared/i18n'
import { Button, ConfirmDialog, EmptyState, Icon, useToast } from '../../shared/ui'
import { refreshCapabilities } from '../runtime'
import { useViewStore } from '../shell'
import { closeApp, openApp } from './api/apps-api'
import { connectApp } from './bridge'
import { pageTitle } from './catalog'
import './apps.css'

const permissionNames = new Map<string, MessageKey>([
  ['agent.run', 'apps.perm.agent'],
  ['network.readPublicSources', 'apps.perm.sources'],
  ['storage.private', 'apps.perm.storage'],
  ['files.export', 'apps.perm.files'],
  ['clipboard.write', 'apps.perm.clipboard']
])

// The first policy permits only the trusted bootstrap. The second policy is
// applied before the frame receives the bundle, revoking the bootstrap URL.
function frameDocument(): string {
  const sdk = new URL('/ark-app-sdk.js', window.location.href).href
  return `<!doctype html><html><head>
    <meta charset="utf-8">
    <meta name="referrer" content="no-referrer">
    <meta http-equiv="x-dns-prefetch-control" content="off">
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src ${sdk} blob:; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; worker-src 'none'">
    <script src="${sdk}"></script>
    <meta http-equiv="Content-Security-Policy" content="script-src blob:">
  </head><body></body></html>`
}

type Prompt = { title: string; detail: string; resolve: (allowed: boolean) => void }

function AppFrame({ page }: { page: PageSpec }): JSX.Element {
  const { t, locale, resolvedTheme } = useI18n()
  const { push } = useToast()
  const [view, setView] = useState<PluginAppView>()
  const [error, setError] = useState<string>()
  const [prompt, setPrompt] = useState<Prompt>()
  const [ready, setReady] = useState(false)
  const [running, setRunning] = useState(false)
  const session = useRef<AbortController>()
  const cancel = useRef<() => Promise<void>>()
  const request = useRef<Prompt>()
  const title = pageTitle(page, locale)
  const setViewMode = useViewStore((s) => s.setView)

  useEffect(() => {
    const controller = new AbortController()
    session.current = controller
    const close = () => controller.abort()
    window.addEventListener('pagehide', close)
    async function load() {
      try {
        removeTokenFromFrameBase()
        const app = await openApp(page.id)
        const release = () => { void closeApp(page.id, app.instance).catch(() => undefined) }
        if (controller.signal.aborted) return release()
        controller.signal.addEventListener('abort', release, { once: true })
        setView(app)
      } catch (reason) {
        if (!controller.signal.aborted) setError(describeError(reason, t))
      }
    }
    // Avoid opening two instances during StrictMode's effect replay.
    queueMicrotask(() => { if (!controller.signal.aborted) void load() })
    return () => {
      window.removeEventListener('pagehide', close)
      close()
      request.current?.resolve(false)
    }
  }, [page.id])

  const fail = (message: string) => {
    session.current?.abort()
    request.current?.resolve(false)
    setPrompt(undefined)
    setRunning(false)
    setError(message)
  }

  useEffect(() => {
    if (!view || ready || error) return
    const timer = window.setTimeout(() => fail(t('apps.failed')), 10_000)
    return () => window.clearTimeout(timer)
  }, [view, ready, error, t])

  const ask = (heading: string, detail: string) => new Promise<boolean>((resolve) => {
    if (request.current || session.current?.signal.aborted || document.hidden) return resolve(false)
    request.current = { title: heading, detail, resolve }
    setPrompt(request.current)
  })

  const attach = (frame: HTMLIFrameElement) => {
    const signal = session.current?.signal
    if (!view || !signal || signal.aborted) return
    if (cancel.current || !frame.contentWindow) return fail(t('apps.failed'))
    const { port1, port2 } = new MessageChannel()
    cancel.current = connectApp({
      signal, view, page: page.id, port: port1,
      ui: {
        t, ask,
        onRunning: setRunning,
        onInactive: () => { fail(t('apps.inactive')); void refreshCapabilities() },
        onReady: () => setReady(true),
        onError: () => fail(t('apps.failed'))
      }
    })
    // Opaque origins require '*'. Only this frame reference gets the port.
    frame.contentWindow.postMessage({
      type: 'ark:open', html: view.html, locale: locale === 'zh-CN' ? locale : 'en', theme: resolvedTheme
    }, '*', [port2])
  }

  const stop = async () => {
    try {
      await cancel.current?.()
    } catch (reason) {
      push('error', t('apps.requestFailed'), describeError(reason, t))
    }
  }

  return (
    <section className="ark-app-host" aria-label={title}>
      <header className="ark-app-host__bar">
        <Button variant="ghost" size="sm" onClick={() => setViewMode('code')}>
          <Icon name="undo" size={14} /> {t('console.top.backToWorkbench')}
        </Button>
        <strong><bdi>{title}</bdi></strong>
        <code>{view?.plugin_id}</code>
        {view && (
          <details className="ark-app-host__permissions">
            <summary><Icon name="shield" size={14} />{t('apps.permissions')}</summary>
            <ul>{view.permissions.map((permission) => {
              const label = permissionNames.get(permission)
              return <li key={permission}>{label ? t(label) : permission}</li>
            })}</ul>
          </details>
        )}
        {running && (
          <Button size="sm" onClick={() => void stop()}>
            <Icon name="stop" size={12} /> {t('apps.stop')}
          </Button>
        )}
      </header>
      {error ? <EmptyState title={t('apps.failed')} hint={error} /> : (
        <>
          {!ready && <p role="status">{t('apps.loading')}</p>}
          {view && (
            <iframe
              title={title}
              sandbox="allow-scripts"
              allow="camera 'none'; microphone 'none'; geolocation 'none'; clipboard-read 'none'; clipboard-write 'none'; payment 'none'; usb 'none'; fullscreen 'none'"
              referrerPolicy="no-referrer"
              srcDoc={frameDocument()}
              onLoad={(event) => attach(event.currentTarget)}
              hidden={!ready}
            />
          )}
        </>
      )}
      {prompt && (
        <ConfirmDialog
          title={prompt.title} detail={prompt.detail}
          confirmLabel={t('apps.allow')} cancelLabel={t('common.cancel')}
          onResolve={(confirmed) => {
            request.current = undefined
            setPrompt(undefined)
            prompt.resolve(confirmed)
          }}
        />
      )}
    </section>
  )
}

/** Leave the old frame and its permissions behind on page, locale or theme changes. */
export function AppHost({ page }: { page?: PageSpec }): JSX.Element {
  const { locale, resolvedTheme, t } = useI18n()
  const setView = useViewStore((s) => s.setView)
  if (!page) return (
    <EmptyState title={t('apps.inactive')} action={
      <Button onClick={() => setView('code')}>{t('console.top.backToWorkbench')}</Button>
    } />
  )
  return <AppFrame key={JSON.stringify([page.id, page.bundle, locale, resolvedTheme])} page={page} />
}
