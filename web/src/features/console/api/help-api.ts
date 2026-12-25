/**
 * Help menu surface: asks arkd to reveal the runtime log directory in the
 * host file manager. No request body: the server resolves the path itself.
 */
import { post } from '../../../shared/api/client'
import type { OpenLogDirResponse } from '../../../shared/contracts'

export function openLogDir(): Promise<OpenLogDirResponse> {
  return post<OpenLogDirResponse>('/v1/runtime/log-dir/open')
}
