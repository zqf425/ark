import { useLayoutStore } from '../../shell'
import type { GoalControlRequest } from '../../../shared/contracts'
import { translateNow } from '../../../shared/i18n/current'
import { clearGoal, controlGoal } from '../../plans'
import { useCodeSessionStore } from '../state/store'
import type { ComposerSubmit } from './Composer'
import { composeWithSkills } from './skill-mention'

/** Only the leading /goal word is reserved. Paths, skill names and prose stay untouched. */
export function parseGoalCommand(text: string): GoalControlRequest | 'show' | 'clear' | null {
  const match = /^\/goal(?:\s+([\s\S]*))?$/u.exec(text.trim())
  if (!match) return null
  const goal = match[1]
  if (!goal || goal === 'edit') return 'show'
  if (goal === 'clear') return 'clear'
  if (goal === 'pause' || goal === 'resume') return { action: goal }
  const edit = /^edit\s+([\s\S]+)$/u.exec(goal)
  return edit ? { action: 'edit', goal: edit[1] } : { action: 'start', goal }
}

/** The server starts the turn. Never forward a control as a chat message or a steer. */
export async function submitGoalCommand(
  command: NonNullable<ReturnType<typeof parseGoalCommand>>,
  threadId: string | null,
  skills: string[],
  onPendingStart?: ComposerSubmit
): Promise<boolean> {
  if (typeof command === 'object' && command.goal) {
    command = { ...command, goal: composeWithSkills(skills, command.goal) }
  } else if (skills.length) {
    throw new Error(translateNow('workbench.plan.commandSkills'))
  }
  if (!threadId) {
    if (typeof command !== 'object' || command.action !== 'start' || !onPendingStart) {
      throw new Error(translateNow('workbench.plan.commandNew'))
    }
    return onPendingStart('', [], command)
  }
  if (command === 'clear') await clearGoal(threadId)
  else if (command !== 'show') await controlGoal(threadId, command)
  const store = useCodeSessionStore.getState()
  if (store.activeThreadId === threadId) useLayoutStore.getState().openPanel('plan')
  return true
}
