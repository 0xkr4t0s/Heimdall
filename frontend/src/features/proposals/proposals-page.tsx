import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  listDecisionsOptions,
  listProposalsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { DecisionOut, ProposalOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { schemaLabel } from "@/features/graph/model"
import { cn } from "@/lib/utils"
import { reviewKey } from "./keys"
import {
  bySource,
  chosenLines,
  hasBlank,
  leadOf,
  nextOpen,
  NO_DRAFT,
  type Draft,
  type Entry,
  type SourceGroup,
  type Statement,
} from "./model"
import { EntryMark, ProposalDetail } from "./proposal-detail"
import { sourceName, useSource } from "./source"
import { SourcePane } from "./source-pane"
import { useDecisions } from "./use-decisions"

/** The most the API lists at once: proposals that wait, and decisions. */
const MOST_OPEN = 500
const MOST_DECISIONS = 200
/** Accept and reject wait this long, so a double press can't decide the next one unread. */
const READ_FIRST_MS = 400

// AI-001, UI-014: everything an extraction or a case investigation found waits here until the operator
// accepts, edits or rejects it, beside the text or picture it was read from.
export function ProposalsPage({ caseId }: { caseId: string }) {
  const path = { case_id: caseId }
  const proposals = useQuery(listProposalsOptions({ path }))
  const decisions = useQuery(
    listDecisionsOptions({ path, query: { limit: MOST_DECISIONS } })
  )

  if (proposals.isError && !proposals.data)
    return (
      <p role="alert" className="text-destructive">
        Couldn't load proposals: {errorMessage(proposals.error)}
      </p>
    )
  // What was decided shows beside what waits, and the review does without it when it can't be read.
  if (!proposals.data || decisions.isPending)
    return <Skeleton className="h-40" />
  return (
    <Review
      caseId={caseId}
      open={proposals.data.items}
      decisions={decisions.data?.items ?? []}
      decisionsError={
        decisions.isError && !decisions.data ? decisions.error : null
      }
    />
  )
}

function Review({
  caseId,
  open,
  decisions,
  decisionsError,
}: {
  caseId: string
  open: ProposalOut[]
  decisions: DecisionOut[]
  decisionsError: unknown
}) {
  const groups = React.useMemo(
    () => bySource(open, decisions),
    [open, decisions]
  )
  const [showDone, setShowDone] = React.useState(false)
  // A source that was finished on this visit stays, so that the list doesn't jump and Undo is at hand.
  const [made, setMade] = React.useState<string[]>([])
  const inView = (g: SourceGroup) =>
    g.left > 0 ||
    g.entries.some((e) => e.decision && made.includes(e.decision.id))
  const shown = groups.filter((g) => showDone || inView(g))
  const done = groups.filter((g) => !inView(g))
  const entries = shown.flatMap((g) => g.entries)

  const [chosen, setChosen] = React.useState<{ id?: string; value?: number }>(
    {}
  )
  const entry =
    entries.find((e) => e.id === chosen.id) ??
    entries.find((e) => !e.decision) ??
    entries[0]
  const [drafts, setDrafts] = React.useState<Record<string, Draft>>({})

  const choose = (id: string) => setChosen({ id })
  const { pending, refusals, last, decide, undo } = useDecisions({
    caseId,
    made,
    setMade,
    onDecided: (decision) => {
      const decided = new Set(decision.proposals.map((p) => p.id))
      const next = nextOpen(entries, entry?.id, decided)
      if (next) choose(next.id)
      else if (entry) choose(entry.id)
    },
    onUndone: (ids) => {
      if (ids.length && !(entry && ids.includes(entry.id))) choose(ids[0])
    },
  })

  if (!entry)
    return (
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>No proposals to review</EmptyTitle>
          <EmptyDescription>
            Use Extract entities on a note or a text item in Evidence (a page
            capture, OCR text or a transcript). What the model finds waits here
            until you accept it.
          </EmptyDescription>
        </EmptyHeader>
        {done.length ? (
          <EmptyContent>
            <ShowDone groups={done} onShow={() => setShowDone(true)} />
          </EmptyContent>
        ) : null}
        <DecisionsError error={decisionsError} />
      </Empty>
    )

  const group = shown.find((g) => g.entries.includes(entry))
  const statements = entry.proposal.statements as Statement[]
  const statement =
    statements.find((st) => st.id === chosen.value) ?? leadOf(entry)
  const draft = drafts[entry.id] ?? NO_DRAFT
  const left = (group?.entries ?? []).flatMap((e) =>
    e.decision ? [] : [e.proposal]
  )
  // One with every line left out has nothing to accept.
  const acceptable = left.filter(
    (p) => chosenLines(p, drafts[p.id] ?? NO_DRAFT).length > 0
  )
  const blank = acceptable.find((p) => hasBlank(p, drafts[p.id] ?? NO_DRAFT))
  const next = nextOpen(entries, entry.id)

  return (
    <div className="flex flex-col gap-4">
      <p className="text-text-secondary">
        {open.length === 0
          ? "Nothing is left to review."
          : `${open.length >= MOST_OPEN ? `The first ${MOST_OPEN} are listed, the rest follow as you go.` : `${open.length} to review.`} Nothing here is in the graph until you accept it.`}
      </p>
      <DecisionsError error={decisionsError} />
      <div className="grid items-start gap-5 lg:grid-cols-[minmax(14rem,18rem)_minmax(0,1fr)_minmax(19rem,24rem)]">
        <div className="flex min-w-0 flex-col gap-3 max-lg:max-h-72 max-lg:overflow-y-auto lg:sticky lg:top-4 lg:max-h-[calc(100svh-2rem)] lg:overflow-y-auto">
          <ProposalList
            caseId={caseId}
            groups={shown}
            chosen={entry}
            refusals={refusals}
            onChoose={choose}
          />
          {done.length && !showDone ? (
            <ShowDone groups={done} onShow={() => setShowDone(true)} />
          ) : null}
        </div>
        {/* Narrow screens have the values right under the list and the source below. */}
        <section aria-label="Source" className="min-w-0 max-lg:order-last">
          <SourcePane
            caseId={caseId}
            sha256={statement.evidence_sha256 ?? null}
            entry={entry}
            statement={statement}
            entries={entries}
            onPick={choose}
          />
        </section>
        <aside
          aria-label="Chosen proposal"
          className="min-w-0 lg:sticky lg:top-4 lg:max-h-[calc(100svh-2rem)] lg:overflow-y-auto"
        >
          <ProposalDetail
            key={entry.id}
            caseId={caseId}
            entry={entry}
            statement={statement}
            onStatement={(value) => setChosen({ id: entry.id, value })}
            draft={draft}
            onDraft={(change) =>
              setDrafts((prev) => ({
                ...prev,
                [entry.id]: change(prev[entry.id] ?? NO_DRAFT),
              }))
            }
            refusal={refusals[entry.decision?.id ?? entry.id]}
            pending={pending}
            onAccept={() => {
              if (!entry.decision) decide("accept", [entry.proposal], drafts)
            }}
            onReject={() => {
              if (!entry.decision) decide("reject", [entry.proposal], drafts)
            }}
            onSkip={next && (() => choose(next.id))}
            onUndo={() => {
              if (entry.decision) undo(entry.decision.id)
            }}
            all={
              left.length > 1
                ? {
                    count: acceptable.length,
                    blank: blank !== undefined,
                    onAccept: () => decide("accept", acceptable, drafts),
                  }
                : undefined
            }
          />
        </aside>
      </div>
      <Keys
        // Each proposal is there for a moment before a key decides it.
        shown={entry.id}
        onUndo={
          !pending && !entry.decision && last ? () => undo(last) : undefined
        }
      />
    </div>
  )
}

/** The keys of the review: they press the buttons that show them, and Z also undoes the last decision. */
function Keys({ shown, onUndo }: { shown: string; onUndo?: () => void }) {
  const shownAt = React.useRef(0)
  React.useEffect(() => {
    shownAt.current = performance.now()
  }, [shown])
  const press = React.useEffectEvent((event: KeyboardEvent) => {
    const key = reviewKey(event)
    if (!key) return
    const button = [
      ...document.querySelectorAll<HTMLButtonElement>("[data-review-key]"),
    ].find((el) => el.dataset.reviewKey === key)
    if (button) {
      event.preventDefault()
      const decides = key !== "j" && key !== "z"
      if (decides && performance.now() - shownAt.current < READ_FIRST_MS) return
      button.click()
    } else if (key === "z" && onUndo) {
      event.preventDefault()
      onUndo()
    }
  })
  React.useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => press(event)
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [])
  return null
}

function DecisionsError({ error }: { error: unknown }) {
  if (!error) return null
  return (
    <p role="alert" className="text-sm text-destructive">
      Couldn't load what you decided before, so it can't be undone here:{" "}
      {errorMessage(error)}
    </p>
  )
}

function ShowDone({
  groups,
  onShow,
}: {
  groups: SourceGroup[]
  onShow: () => void
}) {
  const n = groups.reduce((sum, g) => sum + g.entries.length, 0)
  return (
    <Button variant="outline" size="sm" className="self-start" onClick={onShow}>
      Show {n} decided earlier
    </Button>
  )
}

function ProposalList({
  caseId,
  groups,
  chosen,
  refusals,
  onChoose,
}: {
  caseId: string
  groups: SourceGroup[]
  chosen: Entry
  refusals: Record<string, string>
  onChoose: (id: string) => void
}) {
  const list = React.useRef<HTMLDivElement>(null)
  const entries = groups.flatMap((g) => g.entries)
  // Arrow keys work without clicking into the list first.
  const move = React.useEffectEvent((event: KeyboardEvent) => {
    const at = entries.indexOf(chosen)
    const to = {
      arrowdown: at + 1,
      arrowup: at - 1,
      home: 0,
      end: entries.length - 1,
    }[reviewKey(event) ?? ""]
    if (to === undefined) return
    // The text scrolls by these keys while it has the focus.
    if (
      event.target instanceof Element &&
      event.target.closest("[role=region]")
    )
      return
    event.preventDefault()
    const next = entries[to]
    if (!next) return
    onChoose(next.id)
    list.current?.querySelectorAll<HTMLElement>("[role=option]")[to]?.focus()
  })
  React.useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => move(event)
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [])
  // The line stays in sight when a key or a name in the text chose it, and the focus goes with it.
  React.useEffect(() => {
    const line = list.current?.querySelector<HTMLElement>(
      "[aria-selected=true]"
    )
    line?.scrollIntoView({ block: "nearest" })
    if (document.activeElement?.closest("[role=option]"))
      line?.focus({ preventScroll: true })
  }, [chosen.id])

  return (
    <div
      ref={list}
      role="listbox"
      aria-label="Proposals"
      className="overflow-hidden rounded-xl border bg-card"
    >
      {groups.map((g) => (
        <Group key={g.sha256 ?? ""} caseId={caseId} group={g}>
          {g.entries.map((e) => (
            <Line
              key={e.id}
              entry={e}
              chosen={e === chosen}
              refused={!e.decision && refusals[e.id] !== undefined}
              onChoose={() => onChoose(e.id)}
            />
          ))}
        </Group>
      ))}
    </div>
  )
}

function Group({
  caseId,
  group,
  children,
}: {
  caseId: string
  group: SourceGroup
  children: React.ReactNode
}) {
  const source = useSource(caseId, group.sha256)
  const title = React.useId()
  const name = source.data
    ? sourceName(source.data)
    : group.sha256 === null
      ? "No source on record"
      : source.isError
        ? "A source that couldn't be read"
        : "…"
  return (
    <div role="group" aria-labelledby={title}>
      <div
        id={title}
        className="flex items-baseline justify-between gap-3 border-b bg-muted px-4 py-2 text-sm"
      >
        <span className="min-w-0 truncate font-medium" title={name}>
          {name}
        </span>
        <span className="shrink-0 text-muted-foreground">
          {group.left ? `${group.left} left` : "None left"}
        </span>
      </div>
      {children}
    </div>
  )
}

function Line({
  entry,
  chosen,
  refused,
  onChoose,
}: {
  entry: Entry
  chosen: boolean
  refused: boolean
  onChoose: () => void
}) {
  const { proposal, decision } = entry
  const ends = proposal.statements.flatMap((st) =>
    st.prop_type === "entity" ? [proposal.targets[st.value] ?? st.value] : []
  )
  const type = schemaLabel(proposal.entity_schema)
  return (
    <div
      role="option"
      aria-selected={chosen}
      tabIndex={chosen ? 0 : -1}
      onClick={onChoose}
      className={cn(
        "flex cursor-pointer flex-col gap-0.5 border-b py-2.5 pr-3 pl-4 outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
        chosen
          ? "bg-accent shadow-[inset_3px_0_0_var(--primary)]"
          : "hover:bg-muted"
      )}
    >
      <span className="flex items-baseline justify-between gap-3">
        <span className="min-w-0 font-semibold break-words">
          {proposal.caption || type}
        </span>
        <EntryMark decision={decision} />
      </span>
      <span className="line-clamp-2 text-sm text-muted-foreground">
        {/* A relationship is called by its type: what it links says more. */}
        {[proposal.caption === type ? null : type, ends.join(", ")]
          .filter(Boolean)
          .join(": ")}
      </span>
      {refused ? (
        <span className="text-sm text-destructive">Not accepted, see why</span>
      ) : null}
    </div>
  )
}
