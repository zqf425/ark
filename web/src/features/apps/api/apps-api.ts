import { ApiError, get, post, stream } from '../../../shared/api/client'
import type {
  CodeRunRequest, CodeRunResponse,
  PluginAppView, PluginAppRunRequest, PluginAppTask, PluginAppReadRequest, PluginAppContent, PluginAppSession
} from '../../../shared/contracts'

function path(page: string): string {
  return `/v1/runtime/apps/${encodeURIComponent(page)}`
}

/** Open one registered page. Keep the instance credential in the parent. */
export function openApp(page: string): Promise<PluginAppView> {
  return get<PluginAppView>(path(page))
}

/** The trusted host owns details, mutation revisions and the session credential. */
export function codeRun(page: string, request: CodeRunRequest, signal: AbortSignal): Promise<CodeRunResponse> {
  return post<CodeRunResponse>(path(page) + '/code', request, { signal })
}

/** Release even a late open result when the user switched pages. */
export function closeApp(page: string, instance: string): Promise<void> {
  return post<void>(`${path(page)}/close`, { instance } satisfies PluginAppSession, { keepalive: true })
}

/** Check ownership again before any local side effect, including after a native dialog. */
export function checkApp(page: string, instance: string, signal: AbortSignal): Promise<void> {
  return post<void>(`${path(page)}/check`, { instance } satisfies PluginAppSession, { signal })
}

/** Cancel this view's outstanding reads and invalidate its source references. */
export function cancelReads(page: string, instance: string): Promise<void> {
  return post<void>(path(page) + '/cancel-reads', { instance })
}

export function readSource(page: string, request: PluginAppReadRequest, signal: AbortSignal): Promise<PluginAppContent> {
  return post<PluginAppContent>(`${path(page)}/read`, request, { signal })
}

export function runAction(page: string, request: PluginAppRunRequest, signal: AbortSignal): Promise<PluginAppTask> {
  return post<PluginAppTask>(`${path(page)}/run`, request, { signal })
}

function taskPath(page: string, taskId: string): string {
  return `${path(page)}/tasks/${encodeURIComponent(taskId)}`
}

export function cancelAction(page: string, instance: string, taskId: string): Promise<void> {
  return post<void>(`${taskPath(page, taskId)}/cancel`, { instance })
}

function terminal(task: PluginAppTask): boolean {
  return ['completed', 'failed', 'cancelled', 'inactive'].includes(task.phase)
}

/** Each subscription starts from the current snapshot, including a settled task. */
export async function watchAction(
  page: string, instance: string, task: PluginAppTask, signal: AbortSignal, progress: (phase: string) => void
): Promise<PluginAppTask> {
  progress(task.phase)
  if (terminal(task)) return task
  const url = `${taskPath(page, task.task_id)}/events`
  for (let attempt = 0; ; attempt++) {
    signal.throwIfAborted()
    try {
      for await (const frame of stream(url, { query: { instance }, signal })) {
        if (!frame.data) continue
        const current: PluginAppTask = JSON.parse(frame.data)
        if (current.task_id !== task.task_id) throw new TypeError()
        progress(current.phase)
        if (terminal(current)) return current
      }
      throw new TypeError()
    } catch (error) {
      if (signal.aborted || attempt >= 3 || (error instanceof ApiError && error.status < 500)) throw error
      await new Promise((resolve) => setTimeout(resolve, 400 * 2 ** attempt))
    }
  }
}
