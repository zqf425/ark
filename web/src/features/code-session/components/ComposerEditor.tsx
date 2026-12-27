import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useI18n } from '../../../shared/i18n'
import { CopyButton } from '../../../shared/ui/copy'
import { useRuntimeSkills, useThreadSkills } from '../hooks/use-thread-skills'
import { NEW_TASK_DRAFT_KEY } from '../state/runtime-slice'
import { useCodeSessionStore } from '../state/store'
import { DraftHighlight } from './DraftHighlight'
import { parseGoalCommand } from './goal-command'
import { filterSkills, mentionTokenAt, type MentionToken } from './skill-mention'
import { SkillChip } from './SkillChip'
import { SkillPalette } from './SkillPalette'

const MAX_ROWS = 8

/** Only text is persisted per thread. Mentions and selected chips belong to this editor. */
export function useComposerDraft(threadId: string | null) {
  const key = threadId ?? NEW_TASK_DRAFT_KEY
  const draftText = useCodeSessionStore((s) => s.drafts[key] ?? '')
  const setDraft = useCodeSessionStore((s) => s.setDraft)
  const clearDraft = useCodeSessionStore((s) => s.clearDraft)
  const inputRef = useRef<HTMLTextAreaElement | null>(null)
  const threadSkillView = useThreadSkills(threadId)
  const runtimeSkills = useRuntimeSkills()
  const skills = threadId ? threadSkillView.skills : runtimeSkills
  const skillWarnings = threadId ? threadSkillView.warnings : 0
  const [skillsOpen, setSkillsOpen] = useState(false)
  const [mention, setToken] = useState<MentionToken | null>(null)
  const goalCommand = useMemo(() => parseGoalCommand(draftText), [draftText])
  const token = goalCommand && mention?.query === 'goal' ? null : mention
  const [tokenActive, setTokenActive] = useState(0)
  /** Skill ids picked from the palette, shown as chips; folded into the body on send. */
  const [selectedSkills, setSelectedSkills] = useState<string[]>([])
  const tokenList = useMemo(
    () => (token && skills ? filterSkills(skills, token.query) : []),
    [token, skills]
  )

  // The slash-invocation palette is caret-bound: a draft that no longer holds
  // the token (sent, cleared, thread switch) must drop it, and the highlight
  // resets so a freshly typed `/` highlights the first row again.
  useEffect(() => {
    if (!draftText.trim()) setToken(null)
  }, [draftText])
  useEffect(() => {
    setToken(null)
    setTokenActive(0)
    setSelectedSkills([])
  }, [threadId])

  const insertGoal = (): void => {
    setSkillsOpen(false)
    setToken(null)
    if (!goalCommand) setDraft(key, `/goal ${draftText}`)
    inputRef.current?.focus()
  }

  const toggleSkills = (): void => {
    setToken(null)
    setSkillsOpen((current) => !current)
  }

  // The user can still type while the host is listening or processing speech.
  const appendDictation = (text: string): void => {
    const current = useCodeSessionStore.getState().drafts[key] ?? ''
    const separator = current && !/\s$/.test(current) ? ' ' : ''
    setToken(null)
    setDraft(key, current + separator + text)
  }

  /**
   * A palette pick (menu or token mode) becomes a chip above the textarea
   * instead of `/id` text. Token mode also cuts the typed `/query` out of the
   * draft; the chip is folded back into the body on send (composeWithSkills).
   */
  const applySkill = (id: string): void => {
    const node = inputRef.current
    // Closing the palette is part of the pick: a stale token would keep the
    // palette open after re-render.
    setToken(null)
    setSkillsOpen(false)
    setSelectedSkills((current) => (current.includes(id) ? current : [...current, id]))
    if (!token) {
      node?.focus()
      return
    }
    const before = draftText.slice(0, token.start)
    const after = draftText.slice(token.end)
    const next = `${before}${after}`
    setDraft(key, next)
    if (!node) return
    const caret = before.length
    // The value lands through the store → prop cycle, so the caret restore
    // waits one frame; without it the cursor jumps to the end of the draft.
    requestAnimationFrame(() => {
      const fresh = inputRef.current
      if (fresh) fresh.setSelectionRange(caret, caret)
    })
    node.focus()
  }

  const trackCaret = (node: HTMLTextAreaElement): void => {
    setToken(mentionTokenAt(node.value, node.selectionStart ?? node.value.length))
  }
  const onInput = (node: HTMLTextAreaElement): void => {
    setDraft(key, node.value)
    trackCaret(node)
    setTokenActive(0)
  }

  // Empty results still own Enter so a half-written mention is never sent.
  const handleKey = (event: React.KeyboardEvent<HTMLTextAreaElement>, submit: () => void): void => {
    if (token && !event.shiftKey && tokenList.length && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      event.preventDefault()
      const delta = event.key === 'ArrowDown' ? 1 : -1
      setTokenActive((current) => (current + delta + tokenList.length) % tokenList.length)
    } else if (token && event.key === 'Escape') {
      event.preventDefault()
      setToken(null)
    } else if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault()
      if (!token) return submit()
      const picked = tokenList[Math.min(tokenActive, tokenList.length - 1)]
      if (picked) applySkill(picked.id)
    }
  }

  // A late response can only consume the text and chips included in its snapshot.
  const consume = (): void => {
    if (useCodeSessionStore.getState().drafts[key] === draftText) clearDraft(key)
    setSelectedSkills((current) => current.filter((id) => !selectedSkills.includes(id)))
  }

  return {
    draftText, goalCommand, consume, selectedSkills, appendDictation,
    menu: { insertGoal, toggleSkills, skillCount: skills?.length ?? 0 },
    editor: { inputRef, trackCaret, onInput, handleKey },
    palette: { skills, warnings: skillWarnings, onPick: applySkill, onRefresh: threadSkillView.reload },
    token, tokenActive, setTokenActive, skillsOpen, closeSkills: () => setSkillsOpen(false),
    removeSkill: (id: string) => setSelectedSkills((current) => current.filter((item) => item !== id))
  }
}

export type ComposerDraft = ReturnType<typeof useComposerDraft>

export function ComposerEditor({ draft, threadId, live, pendingStart, inputDisabled, onPaste, onSubmit }: {
  draft: ComposerDraft
  threadId: string | null
  live: boolean
  pendingStart: boolean
  inputDisabled: boolean
  onPaste: React.ClipboardEventHandler<HTMLTextAreaElement>
  onSubmit: () => void
}): JSX.Element {
  const { t } = useI18n()
  const { editor, draftText, selectedSkills, token, skillsOpen, palette } = draft
  const { inputRef } = editor
  const highlightRef = useRef<HTMLDivElement | null>(null)
  const skillName = (id: string): string | undefined => palette.skills?.find((skill) => skill.id === id)?.name

  // Store-backed textarea: writes keep the per-thread draft in sync, and the
  // height follows the stored content so a restored long draft is not clamped
  // to one row.
  const syncHighlightScroll = (node: HTMLTextAreaElement): void => {
    if (!highlightRef.current) return
    highlightRef.current.scrollTop = node.scrollTop
    highlightRef.current.scrollLeft = node.scrollLeft
  }

  const resize = (node: HTMLTextAreaElement): void => {
    node.style.height = 'auto'
    node.style.height = `${Math.min(node.scrollHeight, MAX_ROWS * 22)}px`
    syncHighlightScroll(node)
  }

  // Restored/external draft changes and resize can clamp or restore scroll.
  // Run after the mirror commits so both layers keep the same viewport.
  useLayoutEffect(() => {
    const node = inputRef.current
    if (!node) return
    resize(node)
  }, [threadId, draftText])

  const placeholder = pendingStart
    ? t('canvas.composer.newTaskPlaceholder')
    : threadId
      ? live
        ? t('canvas.composer.steerPlaceholder')
        : t('canvas.composer.sendPlaceholder')
      : t('canvas.composer.noThreadPlaceholder')

  return (
    <>
      {selectedSkills.length > 0 ? (
        <div className="ark-composer__skills" role="list" aria-label={t('canvas.composer.skillsAria')}>
          {selectedSkills.map((id) => (
            <span key={id} role="listitem">
              <SkillChip
                id={id}
                name={skillName(id)}
                onRemove={inputDisabled ? undefined : () => draft.removeSkill(id)}
              />
            </span>
          ))}
        </div>
      ) : null}

      <div className="ark-composer__editor">
        {/* Mention highlight under the textarea: the same text painted twice,
            the mirror recognizing complete mentions and the in-progress token.
            The textarea's own text stays opaque; this layer is only visible
            behind it, so selection/IME/copy behavior is untouched. */}
        <DraftHighlight ref={highlightRef} text={draftText} skills={palette.skills} token={token} />
        <textarea
          ref={inputRef}
          className="ark-composer__input"
          rows={1}
          value={draftText}
          placeholder={placeholder}
          aria-label={live ? t('canvas.composer.steerAria') : t('canvas.composer.sendAria')}
          disabled={inputDisabled}
          onPaste={onPaste}
          onScroll={(event) => syncHighlightScroll(event.currentTarget)}
          onChange={(event) => editor.onInput(event.currentTarget)}
          onSelect={(event) => editor.trackCaret(event.currentTarget)}
          onKeyUp={(event) => {
            if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) {
              editor.trackCaret(event.currentTarget)
            }
          }}
          onKeyDown={(event) => editor.handleKey(event, onSubmit)}
        />
      </div>

      {/* Draft copy: only with text in it, so an empty composer stays clean. */}
      {draftText.trim() ? (
        <CopyButton
          text={draftText}
          label={t('canvas.copy.draft')}
          copiedLabel={t('canvas.copy.copied')}
          className="ark-composer__copy"
        />
      ) : null}

      {/* Menu mode: opened from the + menu, carries its own filter. */}
      {skillsOpen && !token ? (
        <SkillPalette {...palette} canRefresh={Boolean(threadId)} mode="menu" onClose={draft.closeSkills} />
      ) : null}

      {/* Token mode: summoned by typing `/`; the draft is the query. */}
      {!skillsOpen && token ? (
        <SkillPalette
          {...palette}
          canRefresh={false}
          mode="token"
          query={token.query}
          activeIndex={draft.tokenActive}
          onActiveIndexChange={draft.setTokenActive}
        />
      ) : null}
    </>
  )
}
