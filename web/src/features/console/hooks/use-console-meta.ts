import { useEffect } from 'react'
import { refreshWorkspace, useWorkspaceSnapshot } from '../../workspace'

export type ConsoleMeta = {
  workspacePath: string | null
  headSha: string | null
  changeCount: number
  refresh: () => void
}

/** The shell and Changes observe the same root and its generation-matched diff. */
export function useConsoleMeta(): ConsoleMeta {
  const { view, diff } = useWorkspaceSnapshot()
  useEffect(() => { void refreshWorkspace() }, [])
  return {
    workspacePath: view?.active?.path ?? null,
    headSha: diff?.head_sha ?? null,
    changeCount: diff?.file_count ?? 0,
    refresh: () => void refreshWorkspace(true)
  }
}
