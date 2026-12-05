import type { ReactNode } from 'react'
import { Tabs } from '../../../shared/ui'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { useCodeSessionStore } from '../../code-session/state/store'
import type { PanelId } from '../../code-session/state/workbench-slice'
import { ChangesPanel } from './ChangesPanel'
import { FilePanel } from './FilePanel'
import { PlanPanel } from './PlanPanel'
import { SubagentsPanel } from './SubagentsPanel'
import { TerminalPanel } from './TerminalPanel'

const PANEL_TABS: { id: PanelId; labelKey: MessageKey }[] = [
  { id: 'changes', labelKey: 'workbench.panel.changes' },
  { id: 'plan', labelKey: 'workbench.panel.plan' },
  { id: 'subagents', labelKey: 'workbench.panel.subagents' },
  { id: 'file', labelKey: 'workbench.panel.file' },
  { id: 'terminal', labelKey: 'workbench.panel.terminal' }
]

/**
 * Two labelled groups instead of one flat strip. The fourth tab used to carry a
 * literal `│` prefix as a grouping hack, which read as a stray glyph in the
 * label and told the user nothing about why the strip was split.
 */
const PANEL_GROUPS: { labelKey: MessageKey; ariaKey: MessageKey; tabs: PanelId[] }[] = [
  {
    labelKey: 'workbench.slot.groupSession',
    ariaKey: 'workbench.slot.groupSessionAria',
    tabs: ['changes', 'plan', 'subagents']
  },
  {
    labelKey: 'workbench.slot.groupWorkspace',
    ariaKey: 'workbench.slot.groupWorkspaceAria',
    tabs: ['file', 'terminal']
  }
]

function PanelBody({ panel }: { panel: PanelId }): ReactNode {
  switch (panel) {
    case 'changes':
      return <ChangesPanel />
    case 'plan':
      return <PlanPanel />
    case 'subagents':
      return <SubagentsPanel />
    case 'file':
      return <FilePanel />
    case 'terminal':
      return <TerminalPanel />
    default:
      return null
  }
}

/**
 * The right-hand slot: four registered panels behind one tab strip.
 *
 * Switching panels is layout state (`workbench` slice), not thread state, so a
 * panel never triggers a runtime request.
 */
export function PanelSlot(): JSX.Element {
  const { t } = useI18n()
  const activePanel = useCodeSessionStore((s) => s.activePanel)
  const setActivePanel = useCodeSessionStore((s) => s.setActivePanel)
  const toggleRight = useCodeSessionStore((s) => s.toggleRight)
  // Live count for the subagents tab badge. Zero is hidden by the caller, so
  // the tab strip stays quiet when nothing is delegated.
  const activeChildRuns = useCodeSessionStore((s) => s.childRunActiveCount)

  return (
    <section className="ark-panelslot" aria-label={t('workbench.slot.title')}>
      <header className="ark-panelslot__head">
        <h2>{t('workbench.slot.title')}</h2>
        <button
          type="button"
          className="ark-panelslot__close"
          onClick={toggleRight}
          aria-label={t('workbench.slot.close')}
          title={t('workbench.slot.close')}
        >
          ×
        </button>
      </header>
      <div className="ark-panelslot__tabs">
        {PANEL_GROUPS.map((group) => (
          <div className="ark-panelslot__tabgroup" key={group.labelKey}>
            <span className="ark-panelslot__tabgroup-label">{t(group.labelKey)}</span>
            <Tabs
              items={group.tabs.map((id) => {
                const tab = PANEL_TABS.find((row) => row.id === id)
                return {
                  id,
                  label: t(tab?.labelKey ?? 'workbench.panel.changes'),
                  badge:
                    id === 'subagents' && activeChildRuns > 0 ? (
                      <span className="ark-tabs__badge is-live">{activeChildRuns}</span>
                    ) : undefined
                }
              })}
              active={activePanel}
              onChange={setActivePanel}
              label={t(group.ariaKey)}
            />
          </div>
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
            <PanelBody panel={tab.id} />
          </div>
        ))}
      </div>
    </section>
  )
}
