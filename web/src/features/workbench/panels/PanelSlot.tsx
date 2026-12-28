import { useActiveChildCount } from '../../code-session'
import { useLayoutStore, type PanelId } from '../../shell'
import { useEffect, type ComponentType } from 'react'
import type { CapabilitiesResponse } from '../../../shared/contracts'
import { useCapabilities } from '../../runtime'
import { Icon } from '../../../shared/ui'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { ChangesPanel } from './ChangesPanel'
import { FilePanel } from './FilePanel'
import { PlanPanel } from './PlanPanel'
import { SubagentsPanel } from './SubagentsPanel'
import { TerminalPanel } from './TerminalPanel'

type Tab = { id: PanelId; labelKey: MessageKey; icon: string; Body: ComponentType<{ active: boolean }> }

// Only compiled components and local language keys can cross this boundary.
const BUILTINS: Tab[] = [
  { id: 'changes', labelKey: 'workbench.panel.changes', icon: 'code', Body: ChangesPanel },
  { id: 'plan', labelKey: 'workbench.panel.plan', icon: 'layers', Body: PlanPanel },
  { id: 'subagents', labelKey: 'workbench.panel.subagents', icon: 'cpu', Body: SubagentsPanel },
  { id: 'file', labelKey: 'workbench.panel.file', icon: 'file', Body: FilePanel },
  { id: 'terminal', labelKey: 'workbench.panel.terminal', icon: 'terminal', Body: TerminalPanel }
]
const byId = new Map(BUILTINS.map((tab) => ['ark.builtin.code.' + tab.id, tab]))

function visibleTabs(data: CapabilitiesResponse | null, legacy: boolean) {
  const tabs: Tab[] = []
  const unknown: string[] = []
  const seen = new Set<PanelId>()
  let bottomLayout = false
  for (const { slot, panel } of data?.catalog.panels ?? []) {
    const tab = byId.get(panel.id)
    if (!tab) {
      unknown.push(panel.id)
      continue
    }
    if (seen.has(tab.id) || slot !== panel.slot || !panel.required_caps.every((cap) => data?.capabilities.includes(cap))) {
      continue
    }
    if (slot === 'bottom' && (tab.id === 'plan' || tab.id === 'terminal')) bottomLayout = true
    else if (slot !== 'right') continue
    seen.add(tab.id)
    tabs.push(tab)
  }
  // Older hosts put Plan/Terminal at the bottom and had no subagent entry.
  if (legacy) return { tabs: BUILTINS, unknown }
  if (bottomLayout && !seen.has('subagents')) {
    return { tabs: BUILTINS.filter((tab) => seen.has(tab.id) || tab.id === 'subagents'), unknown }
  }
  return { tabs, unknown }
}

/** The host owns tab order and availability. The shell owns selection and visibility. */
export function PanelSlot(): JSX.Element {
  const { t } = useI18n()
  const { data, error, legacy } = useCapabilities()
  const { tabs, unknown } = visibleTabs(data, legacy)
  const selection = useLayoutStore((s) => s.activePanel)
  const activePanel = tabs.some((tab) => tab.id === selection) ? selection : tabs[0]?.id
  const setActivePanel = useLayoutStore((s) => s.setActivePanel)
  useEffect(() => {
    if (activePanel && activePanel !== selection) setActivePanel(activePanel)
  }, [activePanel, selection, setActivePanel])
  // Live count for the subagents tab badge. Zero is hidden, so the tab strip
  // stays quiet when nothing is delegated.
  const activeChildRuns = useActiveChildCount()
  const rightCollapsed = useLayoutStore((s) => s.rightCollapsed)

  return (
    <section className="ark-panelslot" aria-label={t('workbench.slot.title')}>
      <div className="ark-panelslot__tabs" role="tablist" aria-label={t('workbench.slot.title')}>
        {tabs.map((tab) => (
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
        {unknown.length ? (
          <p className="ark-panel__hint">{t('workbench.panel.unknown', { ids: unknown.join(', ') })}</p>
        ) : null}
        {!legacy && error ? <p className="ark-panel__error">{t('workbench.panel.failed', { error })}</p> : null}
        {data && !tabs.length ? <p className="ark-panel__hint">{t('workbench.panel.none')}</p> : null}
        {/*
          Every panel stays mounted and is only hidden while another tab is
          active: switching tabs used to unmount the others, which threw away
          expanded diff rows, terminal entries and the Plan draft. `hidden`
          keeps them out of the accessibility tree and out of hit testing,
          exactly like the collapsed inspector itself.
        */}
        {tabs.map((tab) => (
          <div key={tab.id} hidden={tab.id !== activePanel}>
            <tab.Body active={!rightCollapsed && tab.id === activePanel} />
          </div>
        ))}
      </div>
    </section>
  )
}
