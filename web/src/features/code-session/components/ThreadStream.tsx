import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Button, EmptyState, Icon, useToast } from '../../../shared/ui'
import { useI18n } from '../../../shared/i18n'
import { translateNow } from '../../../shared/i18n/current'
import { describeError } from '../../../shared/api/error-describe'
import { useCodeSessionStore } from '../state/store'
import {
  approvalCards,
  groupByTurn,
  hasLiveItems,
  splitInheritedPrefix,
  userInputCards,
  type ItemView,
  type TurnGroup,
  type TurnView
} from '../state/selectors'
import { TurnBlock } from './TurnBlock'
import { ChatBackdrop } from './ChatBackdrop'
import { LiveActivity } from './LiveActivity'
import { ChildActivityBanner, ChildActivityHint } from './ChildActivityBanner'
import { ApprovalCard } from './ApprovalCard'
import { UserInputCard } from './UserInputCard'
import { Composer } from './Composer'
import { SessionStatsBar } from './SessionStatsBar'
import { rewindAvailabilityByTurn, userTextOfTurn } from './rewind-flow'
import { turnLabelPreview } from './jumprail-preview'
import { startReview } from '../api/turns-api'

/** Pixels of slack that still count as "at the bottom" (caret/last-pixel noise). */
const BOTTOM_THRESHOLD = 32

/**
 * Follow the newest row, event-driven.
 *
 * The previous version rebuilt a dependency string from every item's text
 * length on every render (O(n) per streamed token) and read `scrollHeight` in
 * an effect, forcing a synchronous layout per delta. Content growth is now
 * observed directly: a ResizeObserver coalesces a burst of tokens into at most
 * one scroll write per frame, and no render depends on the row count at all.
 */
function useStickToBottom(threadId: string | null): {
  scrollRef: React.RefObject<HTMLDivElement>
  contentRef: React.RefObject<HTMLDivElement>
  atBottom: boolean
  scrollToBottom: () => void
} {
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const contentRef = useRef<HTMLDivElement | null>(null)
  const atBottomRef = useRef(true)
  const [atBottom, setAtBottom] = useState(true)

  const measure = useCallback(() => {
    const node = scrollRef.current
    if (!node) return
    const next = node.scrollHeight - node.scrollTop - node.clientHeight <= BOTTOM_THRESHOLD
    atBottomRef.current = next
    setAtBottom((prev) => (prev === next ? prev : next))
  }, [])

  const scrollToBottom = useCallback(() => {
    const node = scrollRef.current
    if (!node) return
    node.scrollTop = node.scrollHeight
    atBottomRef.current = true
    setAtBottom(true)
  }, [])

  useEffect(() => {
    const node = scrollRef.current
    if (!node) return undefined
    node.addEventListener('scroll', measure, { passive: true })
    measure()
    return () => node.removeEventListener('scroll', measure)
  }, [measure, threadId])

  useEffect(() => {
    const content = contentRef.current
    if (!content || typeof ResizeObserver === 'undefined') return undefined
    const observer = new ResizeObserver(() => {
      const node = scrollRef.current
      if (!node || !atBottomRef.current) return
      node.scrollTop = node.scrollHeight
    })
    observer.observe(content)
    return () => observer.disconnect()
  }, [threadId])

  // Switching threads lands on the newest row, exactly like the old
  // per-render effect did for a fresh, changed item list.
  useEffect(() => {
    const node = scrollRef.current
    if (!node) return
    node.scrollTop = node.scrollHeight
    atBottomRef.current = true
    setAtBottom(true)
  }, [threadId])

  return { scrollRef, contentRef, atBottom, scrollToBottom }
}

export function ThreadStream({
  threadId,
  onCreateThread
}: {
  threadId: string | null
  onCreateThread?: () => Promise<unknown>
}): JSX.Element {
  const { t } = useI18n()
  const toast = useToast()

  // One slice per channel: an event that only appends a delta leaves
  // `approvals` and `userInputs` untouched, so their subscribers never wake up
  // (see `items-draft.ts`).
  const itemOrder = useCodeSessionStore((s) => s.itemOrder)
  const itemsById = useCodeSessionStore((s) => s.itemsById)
  const turnState = useCodeSessionStore((s) => s.turnState)
  const changedItemIds = useCodeSessionStore((s) => s.changedItemIds)
  const itemOrderChanged = useCodeSessionStore((s) => s.itemOrderChanged)
  const liveItemCount = useCodeSessionStore((s) => s.liveItemCount)
  const activeTurnId = useCodeSessionStore((s) => s.activeTurnId)
  const approvalsById = useCodeSessionStore((s) => s.approvals)
  const userInputsById = useCodeSessionStore((s) => s.userInputs)
  const detailStatus = useCodeSessionStore((s) => s.detailStatus)
  const detailError = useCodeSessionStore((s) => s.detailError)
  const activeThread = useCodeSessionStore((s) => s.threads.find((thread) => thread.thread_id === threadId) ?? null)

  const itemView = useMemo<ItemView>(() => ({ itemOrder, itemsById }), [itemOrder, itemsById])
  // A fork opens with a verbatim prefix of its source's transcript. Fold that
  // prefix behind a disclosure control so the fork never reads as a second copy
  // of the parent conversation; the rows stay one click away.
  const inheritedCount = activeThread?.inherited_item_count ?? 0
  const [showInherited, setShowInherited] = useState(false)
  useEffect(() => {
    setShowInherited(false)
  }, [threadId])
  const foldedCount = Math.min(inheritedCount, itemOrder.length)
  const visibleItemView = useMemo<ItemView>(
    () => (showInherited || foldedCount === 0 ? itemView : splitInheritedPrefix(itemView, foldedCount).visible),
    [itemView, foldedCount, showInherited]
  )
  const turnView = useMemo<TurnView>(
    () => ({
      itemOrder: visibleItemView.itemOrder,
      itemsById: visibleItemView.itemsById,
      turnState,
      changedItemIds,
      itemOrderChanged
    }),
    [visibleItemView, turnState, changedItemIds, itemOrderChanged]
  )

  // Group identity is carried across recomputes so memoized turn blocks bail
  // out; the ref is a cache, not state (the result is a pure function of view).
  // It is reset at the thread boundary because sequence/item channels are not
  // comparable across sessions.
  const groupCache = useRef<{ threadId: string | null; groups: readonly TurnGroup[]; view: TurnView | null }>({
    threadId,
    groups: [],
    view: null
  })
  const groups = useMemo(() => {
    if (groupCache.current.threadId !== threadId) {
      groupCache.current = { threadId, groups: [], view: null }
    }
    const next = groupByTurn(turnView, groupCache.current.groups, groupCache.current.view ?? undefined)
    groupCache.current = { threadId, groups: next, view: turnView }
    return next
  }, [turnView, threadId])

  const rewindByTurn = useMemo(
    () => rewindAvailabilityByTurn({ activeTurnId, turnState, itemsById, itemOrder }),
    [activeTurnId, turnState, itemsById, itemOrder]
  )

  // One label preview per turn, keyed by group identity: `groups` entries are
  // reused by `groupByTurn` while a turn's rows do not change, so this map is
  // not rebuilt per streamed token either.
  const previewByTurn = useMemo(
    () => new Map(groups.map((group) => [group.turnId, turnLabelPreview(userTextOfTurn(group))])),
    [groups]
  )
  const approvals = useMemo(() => approvalCards({ approvals: approvalsById }), [approvalsById])
  // The live gate channel renders only *pending* prompts at the stream bottom.
  // Answered ones are conversation history: they anchor into their own turn
  // (TurnBlock renders the durable `user_input` item as one collapsed summary
  // row) where the question was asked, so the bottom never accumulates a stack
  // of settled "需要你的输入" cards, and the answer survives a thread switch
  // (detail seed rebuilds it from the durable row) instead of vanishing with
  // the in-memory channel.
  const userInputs = useMemo(() => userInputCards({ userInputs: userInputsById }), [userInputsById])
    .filter((request) => request.status === 'pending')
  const live = useMemo(
    () => hasLiveItems({ ...visibleItemView, liveItemCount }),
    [visibleItemView, liveItemCount]
  )

  const { scrollRef, contentRef, atBottom, scrollToBottom } = useStickToBottom(threadId)

  const resolveApprovalLocally = useCodeSessionStore((s) => s.noteApprovalResolved)
  const answerInputLocally = useCodeSessionStore((s) => s.noteUserInputAnswered)
  const toggleLeft = useCodeSessionStore((s) => s.toggleLeft)

  // The review action starts a system-composed turn; progress then flows
  // through the same event stream as any other turn.
  const [reviewBusy, setReviewBusy] = useState(false)
  const startReviewTurn = async (): Promise<void> => {
    if (!threadId || reviewBusy) return
    setReviewBusy(true)
    try {
      await startReview(threadId)
      toast.push('success', t('canvas.header.reviewStarted'))
    } catch (error) {
      toast.push('error', t('canvas.header.reviewFailed'), describeError(error, translateNow))
    } finally {
      setReviewBusy(false)
    }
  }

  const jumpToTurn = useCallback((turnId: string): void => {
    document.getElementById(`ark-turn-${turnId}`)?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  }, [])

  // Rail entry label: turn number plus the first characters of the user's
  // input; turns without user text (system/review turns) fall back to the
  // plain turn number.
  const turnLabel = useCallback(
    (index: number): string => {
      const group = groups[index]
      const preview = group ? previewByTurn.get(group.turnId) : undefined
      return preview
        ? t('canvas.jumpRail.turnWithPreview', { index: index + 1, preview })
        : t('canvas.jumpRail.turn', { index: index + 1 })
    },
    [groups, previewByTurn, t]
  )

  if (!threadId) {
    return (
      <section className="ark-stream ark-stream--empty">
        <ChatBackdrop />
        <div className="ark-stream__emptycall">
          <div className="ark-hero-stage" aria-hidden="true">
            <div className="ark-hero-stage__window">
              <div className="ark-hero-stage__bar">
                <i />
                <i />
                <i />
              </div>
              <div className="ark-hero-stage__canvas">
                <div className="ark-hero-stage__rail">
                  <i />
                  <i />
                  <i />
                </div>
                <div className="ark-hero-stage__lines">
                  <i />
                  <i className="is-wide" />
                  <i className="is-narrow" />
                </div>
              </div>
            </div>
          </div>
          <p className="ark-stream__emptykicker" aria-hidden="true">
            {t('canvas.empty.kicker')}
          </p>
          <EmptyState title={t('canvas.empty.title')} hint={t('canvas.empty.hint')} />
          {onCreateThread ? (
            <Button variant="primary" size="sm" onClick={() => void onCreateThread()}>
              {t('canvas.empty.create')}
            </Button>
          ) : null}
        </div>
      </section>
    )
  }

  return (
    <section className="ark-stream">
      <ChatBackdrop />
      <header className={`ark-threadfocus${live ? ' is-live' : ''}`}>
        <div className="ark-threadfocus__identity">
          <div className="ark-threadfocus__title">
            <Icon name="bolt" size={16} className="ark-threadfocus__glyph" />
            <h1 title={activeThread?.title ?? ''}>{activeThread?.title || t('canvas.untitled')}</h1>
          </div>
          <div className={`ark-threadfocus__sub${live ? ' is-live' : ''}`}>
            <b className="ark-threadfocus__state" aria-live="polite">
              {live ? t('canvas.live') : t('canvas.ready')}
            </b>
            <SessionStatsBar threadId={threadId} />
          </div>
        </div>
        <div className="ark-threadfocus__actions">
          <button
            type="button"
            className="ark-threadfocus__iconbtn"
            title={t('workbench.layout.hideThreads')}
            aria-label={t('workbench.layout.hideThreads')}
            onClick={toggleLeft}
          >
            <Icon name="menu" size={16} />
          </button>
          <Button
            variant="ghost"
            size="sm"
            className="ark-threadfocus__review"
            disabled={live || reviewBusy}
            onClick={() => void startReviewTurn()}
          >
            <Icon name="code" size={13} />
            {reviewBusy ? t('canvas.header.reviewBusy') : t('canvas.header.review')}
          </Button>
        </div>
      </header>
      {/* Active background children stay visible above the canvas even while
          the stream scrolls; the durable list lives in the subagents panel. */}
      <ChildActivityBanner threadId={threadId} />
      <div className="ark-stream__scroll" ref={scrollRef}>
        {/* Inner wrapper exists so a single ResizeObserver can see content
            growth; the flex gaps are inherited so the layout is unchanged. */}
        <div className="ark-stream__content" ref={contentRef}>
          {detailStatus === 'loading' ? <p className="ark-stream__hint">{t('canvas.detailLoading')}</p> : null}
          {detailStatus === 'error' ? (
            <div className="ark-stream__hint is-error">
              {t('canvas.detailFailed', { error: detailError ?? t('common.unknownError') })}
            </div>
          ) : null}

          {groups.length === 0 && detailStatus === 'ready' ? (
            <EmptyState title={t('canvas.emptyThreadTitle')} hint={t('canvas.emptyThreadHint')} />
          ) : null}

          {foldedCount > 0 ? (
            <button
              type="button"
              className="ark-stream__inherited"
              aria-expanded={showInherited}
              onClick={() => setShowInherited((value) => !value)}
            >
              {showInherited
                ? t('canvas.inherited.hide')
                : t('canvas.inherited.show', { count: foldedCount })}
            </button>
          ) : null}

          {groups.map((group) => (
            <TurnBlock
              key={group.turnId}
              threadId={threadId}
              group={group}
              availability={rewindByTurn.get(group.turnId) ?? 'hidden'}
            />
          ))}

          {approvals.map((approval) => (
            <ApprovalCard key={approval.approval_id} approval={approval} onResolved={resolveApprovalLocally} />
          ))}
          {userInputs.map((request) => (
            <UserInputCard key={request.request_id} request={request} onAnswered={answerInputLocally} />
          ))}

          {/* Live mirror of the newest streaming item: the process card above
              scrolls out of view, so "thinking vs stuck" is answered here. */}
          <LiveActivity />
        </div>
      </div>

      {groups.filter((group) => previewByTurn.get(group.turnId)).length > 0 ? (
        <nav className="ark-jumprail" aria-label={t('canvas.jumpRail.aria')}>
          {groups.map((group, index) => {
            const preview = previewByTurn.get(group.turnId)
            if (!preview) return null
            return (
              <button
                key={group.turnId}
                type="button"
                className={index === groups.length - 1 ? 'is-current' : undefined}
                title={preview}
                aria-label={turnLabel(index)}
                onClick={() => jumpToTurn(group.turnId)}
              >
                <span className="ark-jumprail__num" aria-hidden="true">{index + 1}</span>
                <span className="ark-jumprail__preview" aria-hidden="true">
                  {preview}
                </span>
              </button>
            )
          })}
        </nav>
      ) : null}

      {!atBottom ? (
        <button type="button" className="ark-stream__jump" onClick={scrollToBottom}>
          {t('canvas.jumpToLatest')}
        </button>
      ) : null}

      {/*
        Runtime overrides live inside the composer: model/permission/reasoning,
        the workspace project menu and context/compaction are all toolbar pills,
        so nothing is permanently docked above the input. Keyed by thread so
        switching sessions remounts the textarea: the composer keeps its
        message locally, and an unkeyed one would carry the previous thread's
        unsent draft (ready to be sent to the new one).
      */}
      <div className="ark-composer-stack">
        <ChildActivityHint threadId={threadId} />
        <Composer key={threadId ?? ''} threadId={threadId} />
      </div>
    </section>
  )
}
