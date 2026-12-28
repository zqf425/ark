/** The settings surface only needs effective scan roots and their source aliases. */
import { useCallback, useEffect, useRef, useState } from 'react'
import type { LoadStatus, SkillDiagnostics } from '../../../shared/contracts'
import { useMounted } from '../../../shared/api/use-mounted'
import { listSkills } from '../api/skills-api'
import { describeApiError } from '../../../shared/api/outcome'

export type SkillsApi = {
  roots: string[]
  rootAliases: NonNullable<SkillDiagnostics['root_aliases']>
  status: LoadStatus
  error: string | null
  refresh: () => Promise<void>
}

export function useSkills(): SkillsApi {
  const [roots, setRoots] = useState<string[]>([])
  const [rootAliases, setRootAliases] = useState<SkillsApi['rootAliases']>({})
  const [status, setStatus] = useState<LoadStatus>('idle')
  const [error, setError] = useState<string | null>(null)
  const mounted = useMounted()
  const sequence = useRef(0)

  const refresh = useCallback(async () => {
    const request = ++sequence.current
    setStatus('loading')
    try {
      const response = await listSkills()
      if (!mounted.current || request !== sequence.current) return
      setRoots(response.roots ?? [])
      setRootAliases(response.root_aliases ?? {})
      setError(null)
      setStatus('ready')
    } catch (thrown) {
      if (!mounted.current || request !== sequence.current) return
      setError(describeApiError(thrown).message)
      setStatus('error')
    }
  }, [mounted])

  useEffect(() => {
    void refresh()
  }, [refresh])

  return { roots, rootAliases, status, error, refresh }
}
