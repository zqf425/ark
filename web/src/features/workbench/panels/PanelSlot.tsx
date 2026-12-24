import type { ReactNode } from 'react'
import { Icon } from '../../../shared/ui'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { useCodeSessionStore } from '../../code-session/state/store'
import type { PanelId } from '../../code-session/state/workbench-slice'
import { ChangesPanel } from './ChangesPanel'
import { FilePanel } from './FilePanel'
import { PlanPanel } from './PlanPanel'
import { SubagentsPanel } from './SubagentsPanel'
import { TerminalPanel } from './TerminalPanel'

const PANEL_TABS: { id: PanelId; labelKey: MessageKey; icon: string }[] = [
  { id: 'changes', labelKey: 'workbench.panel.changes', icon: 'code' },
  { id: 'plan', labelKey: 'workbench.panel.plan', icon: 'layers' },
  { id: 'subagents', labelKey: 'workbench.panel.subagents', icon: 'cpu' },
  { id: 'file', labelKey: 'workbench.panel.file', icon: 'file' },
  { id: 'terminal', labelKey: 'workbench.panel.terminal', icon: 'terminal' }
]

function PanelBody({ panel, active }: { panel: PanelId; active: boolean }): ReactNode {
  switch (panel) {
    case 'changes':
      return <ChangesPanel active={active} />
    case 'plan':
      return <PlanPanel active={active} />
    case 'subagents':
      return <SubagentsPanel />
    case 'file':
      return <FilePanel active={active} />
    case 'terminal':
      return <TerminalPanel active={active} />
    default:
      return null
  }
}

/**
 * The right-hand slot: the five registered panels behind one flat tab row
 * (changes / plan / subagents / file / terminal), exactly as the design lays
 * them out. Switching panels is layout state (`workbench` slice), not thread
 * state, so a panel never triggers a runtime request.
 */
export function PanelSlot(): JSX.Element {
  const { t } = useI18n()
  const activePanel = useCodeSessionStore((s) => s.activePanel)
  const setActivePanel = useCodeSessionStore((s) => s.setActivePanel)
  // Live count for the subagents tab badge. Zero is hidden, so the tab strip
  // stays quiet when nothing is delegated.
  const activeChildRuns = useCodeSessionStore((s) => s.childRunActiveCount)
  const rightCollapsed = useCodeSessionStore((s) => s.rightCollapsed)

  return (
    <section className="ark-panelslot" aria-label={t('workbench.slot.title')}>
      <div className="ark-panelslot__tabs" role="tablist" aria-label={t('workbench.slot.title')}>
        {PANEL_TABS.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            aria-selected={activePanel === tab.id}
            className={`ark-panel-tab${activePanel === tab.id ? ' is-active' : ''}`}
            onClick={() => setActivePanel(tab.id)}
          >
            <Icon name={tab.icon} size={13} />
            <span>{t(tab.labelKey)}</span>
            {tab.id === 'subagents' && activeChildRuns > 0 ? (
              <span className="ark-panel-tab__badge">{activeChildRuns}</span>
            ) : null}
          </button>
        ))}
      </div>
      <div className="ark-panelslot__body">
        {/*
          Every panel stays mounted and is only hidden while another tab is
          active: switching tabs used to unmount the others, which threw away
          expanded diff rows, terminal entries and the Plan draft. `hidden`
          keeps them out of the accessibility tree and out of hit testing,
          exactly like the collapsed inspector itself.
        */}
        {PANEL_TABS.map((tab) => (
          <div key={tab.id} hidden={tab.id !== activePanel}>
            <PanelBody panel={tab.id} active={!rightCollapsed && tab.id === activePanel} />
          </div>
        ))}
      </div>
    </section>
  )
}
