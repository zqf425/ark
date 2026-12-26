import { useState } from 'react'
import type { GoalControlRequest, PlanView } from '../../../shared/contracts'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { Button } from '../../../shared/ui'
import { useCodeSessionStore } from '../../code-session/state/store'

const REASONS = new Map<string, MessageKey>([
  ['budget', 'workbench.plan.reason.budget'],
  ['no_progress', 'workbench.plan.reason.noProgress'],
  ['interrupted', 'workbench.plan.reason.interrupted'],
  ['failed', 'workbench.plan.reason.failed'],
  ['blocked', 'workbench.plan.reason.blocked'],
  ['inactive', 'workbench.plan.reason.inactive'],
  ['waiting', 'workbench.plan.reason.waiting'],
  ['stalled', 'workbench.plan.reason.stalled']
])

export function GoalControls({ plan, goal, busy, onWrite }: {
  plan: PlanView
  goal: string
  busy: boolean
  onWrite: (command: GoalControlRequest | 'save' | 'clear') => Promise<void>
}): JSX.Element {
  const { t } = useI18n()
  const run = plan.goal_run
  const [limit, setLimit] = useState(String(run?.max_turns ?? 8))
  const turnBusy = useCodeSessionStore((s) => Boolean(s.activeTurnId) || s.streamStatus !== 'open')
  const active = run?.status === 'active'
  const resumable = run?.status === 'paused' || run?.status === 'blocked'
  const changed = plan.goal !== goal
  const max = Number(limit)
  const invalid = !Number.isInteger(max) || max < 1 || max > 50
  const resume = resumable && !changed && run.turns < 50
  const launchDisabled = busy || turnBusy || invalid || !goal || (resume && max <= run.turns)
  const reason = run?.reason && REASONS.get(run.reason)

  return (
    <div className="ark-plan__goal">
      {run ? (
        <div className={`ark-plan__progress is-${run.status}`} role="status">
          <strong>{t(`workbench.plan.run.${run.status}`)}</strong>
          <span>{t('workbench.plan.turns', { used: run.turns, limit: run.max_turns })}</span>
        </div>
      ) : null}
      <p>{reason ? t(reason) : t(active ? 'workbench.plan.runningHint' : 'workbench.plan.goalHint')}</p>
      {!active ? (
        <label className="ark-panel__label">
          {t('workbench.plan.maxTurns')}
          <input className="ark-field__input" type="number" min={1} max={50} value={limit} disabled={busy}
            onChange={(event) => setLimit(event.target.value)} />
        </label>
      ) : null}
      <div className="ark-panel__actions">
        {active ? (
          <Button size="sm" variant="primary" disabled={busy} onClick={() => void onWrite({ action: 'pause' })}>
            {t('workbench.plan.pause')}
          </Button>
        ) : (
          <Button size="sm" variant="primary" disabled={launchDisabled}
            onClick={() => void onWrite(resume ? { action: 'resume', max_turns: max } : { action: 'start', goal, max_turns: max })}>
            {t(resume ? 'workbench.plan.resume' : run && !changed ? 'workbench.plan.restart' : 'workbench.plan.start')}
          </Button>
        )}
        {!run || (changed && !active) ? (
          <Button size="sm" disabled={busy || !goal || (!!run && invalid)}
            onClick={() => void onWrite(run ? { action: 'edit', goal, max_turns: max } : 'save')}>
            {t('workbench.plan.saveGoal')}
          </Button>
        ) : null}
        <Button size="sm" disabled={busy || !plan.goal} onClick={() => void onWrite('clear')}>
          {t('workbench.plan.clear')}
        </Button>
      </div>
    </div>
  )
}
