import { useEffect, useRef, useState } from 'react'
import { describeError } from '../../../shared/api/error-describe'
import { translateNow } from '../../../shared/i18n/current'
import type { WorkspaceFilePreview } from '../../../shared/contracts'
import { EmptyState, highlightSource, Markdown } from '../../../shared/ui'
import { useI18n } from '../../../shared/i18n'
import { useCodeSessionStore } from '../../code-session/state/store'
import { workspaceBasename } from '../../code-session/components/thread-projects'
import { getWorkspaceFilePreview } from '../api/workbench-api'
import { previewModeOf } from '../api/file-dispatch'

function describe(error: unknown): string {
  return describeError(error, translateNow)
}

export function FilePanel({ active = true }: { active?: boolean }): JSX.Element {
  const { t } = useI18n()
  const threadId = useCodeSessionStore((state) => state.activeThreadId)
  const path = useCodeSessionStore((state) => state.selectedFilePath)
  const workbenchRevision = useCodeSessionStore((state) => state.workbenchRevision)
  const panelVisible = active
  const setActivePanel = useCodeSessionStore((state) => state.setActivePanel)
  const [file, setFile] = useState<WorkspaceFilePreview | null>(null)
  const [error, setError] = useState<string | null>(null)
  /**
   * Newest preview request. Abort alone is not enough: a transport that ignores
   * the signal would still let a slow older response paint over a newer one.
   */
  const latestLoad = useRef(0)

  useEffect(() => {
    if (!threadId || !path) {
      // Retire anything in flight so a late response cannot repaint the
      // cleared panel.
      latestLoad.current += 1
      setFile(null)
      setError(null)
      return
    }
    if (!panelVisible) return
    const controller = new AbortController()
    const ticket = latestLoad.current + 1
    latestLoad.current = ticket
    const isCurrent = (): boolean => !controller.signal.aborted && latestLoad.current === ticket
    void getWorkspaceFilePreview(path, threadId, controller.signal).then((next) => {
      if (!isCurrent()) return
      setFile(next)
      setError(null)
    }).catch((reason) => {
      if (!isCurrent()) return
      setFile(null)
      setError(describe(reason))
    })
    return () => controller.abort()
  }, [threadId, path, workbenchRevision, panelVisible])

  if (!threadId || !path) {
    return <EmptyState title={t('workbench.noFileTitle')} hint={t('workbench.noFileHint')} />
  }
  if (error) {
    return (
      <EmptyState
        title={t('workbench.filePreviewFailedTitle')}
        hint={t('workbench.filePreviewFailedHint', { error })}
      />
    )
  }
  if (!file) return <p className="ark-panel__hint">{t('workbench.filePreviewLoading')}</p>
  const mode = previewModeOf(file.path, file.binary)
  return (
    <section className="ark-panel">
      <header className="ark-panel__head ark-panel__head--file">
        <div>
          <h2>{workspaceBasename(file.path)}</h2>
          <span className="ark-panel__path" title={file.path}>{file.path}</span>
        </div>
        <span className="ark-chip">{mode}</span>
      </header>
      <button type="button" className="ark-linkbtn" onClick={() => setActivePanel('changes')}>{t('workbench.fileLocate')}</button>
      {mode === 'binary' ? (
        <EmptyState title={t('workbench.fileBinaryTitle')} hint={t('workbench.fileBinaryHint', { size: file.size_bytes })} />
      ) : mode === 'markdown' ? (
        <div className="ark-panel__markdown">
          <Markdown text={file.content} />
        </div>
      ) : (
        <pre className="ark-panel__code ark-codehl">
          <code className="hljs" dangerouslySetInnerHTML={{ __html: highlightSource(file.content, file.path) }} />
        </pre>
      )}
      {file.truncated ? <p className="ark-panel__hint">{t('workbench.fileTruncated')}</p> : null}
    </section>
  )
}
