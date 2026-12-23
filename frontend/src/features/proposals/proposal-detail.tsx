import * as React from "react"
import { Link } from "@tanstack/react-router"

import type { DecidedStatement, DecisionOut } from "@/api/gen/types.gen"
import { AiMark, StateMark } from "@/components/state-mark"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { propLabel, schemaLabel } from "@/features/graph/model"
import { cn } from "@/lib/utils"
import { Key } from "./key"
import {
  chosenLines,
  hasBlank,
  type Draft,
  type Entry,
  type Statement,
} from "./model"
import { sourceName, useSource } from "./source"

export function EntryMark({ decision }: { decision: DecisionOut | null }) {
  return decision === null ? (
    <StateMark state="not_checked" />
  ) : decision.action === "accept" ? (
    <StateMark state="checked" />
  ) : (
    <StateMark state="ruled_out" label="Rejected" />
  )
}

/** What a key presses, on the button that shows it. */
const pressedBy = (key: string) => ({
  "data-review-key": key.toLowerCase(),
  "aria-keyshortcuts": key,
})

/** The chosen proposal: its values, and what can be done with it. */
export function ProposalDetail({
  caseId,
  entry,
  statement,
  onStatement,
  draft,
  onDraft,
  refusal,
  pending,
  onAccept,
  onReject,
  onSkip,
  onUndo,
  all,
}: {
  caseId: string
  entry: Entry
  /** The value whose passage the source shows. */
  statement: Statement
  onStatement: (id: number) => void
  draft: Draft
  onDraft: (change: (draft: Draft) => Draft) => void
  /** Why the last attempt was refused. */
  refusal?: string
  pending: boolean
  onAccept: () => void
  onReject: () => void
  onSkip?: () => void
  onUndo: () => void
  /** What is left from this source, when that is more than this one. */
  all?: { count: number; blank: boolean; onAccept: () => void }
}) {
  const { proposal, decision } = entry
  const heading = React.useId()
  const type = schemaLabel(proposal.entity_schema)
  // Where it matters: a proposal of a case investigation can quote several files.
  const sources = new Set(
    (proposal.statements as Statement[]).map((st) => st.evidence_sha256 ?? null)
  )
  const setEdit = (id: number, value: string | undefined) =>
    onDraft(({ off, edits }) => {
      const next = { ...edits }
      if (value === undefined) delete next[id]
      else next[id] = value
      return { off, edits: next }
    })
  const toggle = (id: number) =>
    onDraft(({ off, edits }) => ({
      off: off.includes(id) ? off.filter((o) => o !== id) : [...off, id],
      edits,
    }))

  return (
    <article
      aria-labelledby={heading}
      className={cn(
        "flex flex-col gap-4 rounded-xl border bg-card p-5",
        !decision && "border-dashed border-ai/60"
      )}
    >
      <header className="flex flex-col gap-1">
        <h2 id={heading} className="text-lg font-semibold break-words">
          {proposal.caption || type}
        </h2>
        <p className="text-sm text-muted-foreground">
          {type}
          {!decision && entry.proposal.entity_live
            ? ". Adds to an entity already in the graph"
            : null}
        </p>
        {decision ? (
          <EntryMark decision={decision} />
        ) : (
          <AiMark model={proposal.model} prompt={proposal.prompt} />
        )}
      </header>
      <ul aria-label="Values" className="flex flex-col border-b">
        {(proposal.statements as Statement[]).map((st) => (
          <Row
            key={st.id}
            caseId={caseId}
            statement={st}
            target={
              st.prop_type === "entity"
                ? (proposal.targets[st.value] ?? st.value)
                : undefined
            }
            current={st.id === statement.id}
            onChoose={() => onStatement(st.id)}
            showSource={sources.size > 1}
            decided={decision ? (st as DecidedStatement) : undefined}
            off={draft.off.includes(st.id)}
            onToggle={() => toggle(st.id)}
            edit={draft.edits[st.id]}
            onEdit={(value) => setEdit(st.id, value)}
            disabled={pending}
          />
        ))}
      </ul>
      {refusal ? (
        <p role="alert" className="text-sm break-words text-destructive">
          {decision ? "This can't be undone" : "This wasn't decided"}: {refusal}
        </p>
      ) : null}
      {entry.decision ? (
        <Decided
          caseId={caseId}
          entry={entry}
          pending={pending}
          onUndo={onUndo}
          onSkip={onSkip}
        />
      ) : (
        <Open
          total={entry.proposal.statements.length}
          chosen={chosenLines(entry.proposal, draft).length}
          blank={hasBlank(entry.proposal, draft)}
          pending={pending}
          onAccept={onAccept}
          onReject={onReject}
          onSkip={onSkip}
          all={all}
        />
      )}
    </article>
  )
}

function Skip({ onSkip, label }: { onSkip?: () => void; label: string }) {
  if (!onSkip) return null
  return (
    <Button variant="outline" size="sm" onClick={onSkip} {...pressedBy("J")}>
      {label}
      <Key name="J" />
    </Button>
  )
}

function Open({
  total,
  chosen,
  blank,
  pending,
  onAccept,
  onReject,
  onSkip,
  all,
}: {
  total: number
  chosen: number
  blank: boolean
  pending: boolean
  onAccept: () => void
  onReject: () => void
  onSkip?: () => void
  all?: { count: number; blank: boolean; onAccept: () => void }
}) {
  return (
    <>
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          disabled={pending || chosen === 0 || blank}
          onClick={onAccept}
          {...pressedBy("A")}
        >
          {chosen === total ? "Accept" : `Accept ${chosen} of ${total}`}
          <Key name="A" />
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={pending}
          onClick={onReject}
          {...pressedBy("R")}
        >
          Reject
          <Key name="R" />
        </Button>
        <Skip onSkip={onSkip} label="Skip" />
      </div>
      <p className="text-sm text-muted-foreground">
        {blank ? (
          <span className="text-destructive">
            An edited value can&apos;t be empty.{" "}
          </span>
        ) : null}
        Unticked lines are rejected. An edited value is saved as yours, citing
        the same evidence.
      </p>
      {all ? (
        <div className="flex flex-col items-start gap-2 border-t pt-4">
          <Button
            size="sm"
            variant="outline"
            disabled={pending || all.blank || all.count === 0}
            onClick={all.onAccept}
            {...pressedBy("Shift+A")}
          >
            Accept all {all.count} left from this source
            <Key name="Shift A" />
          </Button>
          {all.blank && !blank ? (
            <p className="text-sm text-destructive">
              One of them has an edited value that is empty.
            </p>
          ) : null}
        </div>
      ) : null}
    </>
  )
}

function Decided({
  caseId,
  entry,
  pending,
  onUndo,
  onSkip,
}: {
  caseId: string
  entry: Extract<Entry, { decision: DecisionOut }>
  pending: boolean
  onUndo: () => void
  onSkip?: () => void
}) {
  const { decision, proposal } = entry
  const accepted = decision.action === "accept"
  const others = decision.proposals.length - 1
  return (
    <>
      <p className="text-sm text-text-secondary">
        {accepted ? "Accepted " : "Rejected "}
        <Time value={decision.decided_at} />
        {proposal.came_along
          ? ", because something you accepted links to it"
          : null}
        .
        {decision.merged
          ? ` ${decision.merged} ${decision.merged === 1 ? "merge" : "merges"} with something already in the graph came of it.`
          : null}
        {others
          ? ` Undo also takes back the ${others === 1 ? "other one" : `other ${others}`} decided with it.`
          : null}
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <Button
          size="sm"
          variant="outline"
          disabled={pending}
          onClick={onUndo}
          {...pressedBy("Z")}
        >
          Undo
          <Key name="Z" />
        </Button>
        <Skip onSkip={onSkip} label="Next to review" />
        {accepted ? (
          <Link
            to="/cases/$caseId/graph"
            params={{ caseId }}
            search={{ root: proposal.entity_id }}
            className="px-1 text-sm text-accent-foreground hover:underline"
          >
            Open in the graph
          </Link>
        ) : null}
      </div>
    </>
  )
}

function Row({
  caseId,
  statement: st,
  target,
  current,
  onChoose,
  showSource,
  decided,
  off,
  onToggle,
  edit,
  onEdit,
  disabled,
}: {
  caseId: string
  statement: Statement
  /** What a link points at, by name. */
  target?: string
  current: boolean
  onChoose: () => void
  showSource: boolean
  decided?: DecidedStatement
  off: boolean
  onToggle: () => void
  edit?: string
  onEdit: (value: string | undefined) => void
  disabled: boolean
}) {
  const label = propLabel(st.prop)
  const value = target ?? st.value
  const editing = !decided && edit !== undefined
  // The field takes the focus when it is asked for, not when the operator comes back to the proposal:
  // the review's keys would be typed into it.
  const [asked, setAsked] = React.useState(false)
  return (
    <li
      data-current={current || undefined}
      className={cn(
        "grid grid-cols-[auto_minmax(0,1fr)_auto] items-start gap-x-3 border-t py-2.5",
        current && "bg-ai/5"
      )}
    >
      {decided ? (
        <span />
      ) : (
        <input
          type="checkbox"
          aria-label={`Take ${label}: ${value}`}
          className="mt-1 size-4 accent-primary"
          checked={!off}
          disabled={disabled}
          onChange={onToggle}
        />
      )}
      <div className="flex min-w-0 flex-col gap-0.5">
        {editing ? (
          <>
            <span className="text-sm text-muted-foreground">{label}</span>
            <Input
              aria-label={`New value for ${label}`}
              autoFocus={asked}
              value={edit}
              onFocus={onChoose}
              onChange={(e) => onEdit(e.target.value)}
              // Enter is done with it: the review's keys work again.
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing)
                  e.currentTarget.blur()
              }}
              disabled={disabled}
            />
            <span className="text-sm break-words text-muted-foreground">
              Read as {st.value}
            </span>
          </>
        ) : (
          <button
            type="button"
            aria-label={`${label}: ${decided?.edited_to ?? value}`}
            aria-pressed={current}
            title="Show where this was read"
            onClick={onChoose}
            className="flex min-w-0 flex-col gap-0.5 rounded-sm text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="text-sm text-muted-foreground">{label}</span>
            <span
              className={cn(
                "font-medium break-words",
                (off || (decided && !decided.accepted && !decided.edited_to)) &&
                  "text-muted-foreground line-through"
              )}
            >
              {decided?.edited_to ?? value}
            </span>
          </button>
        )}
        {decided?.edited_to ? (
          <span className="text-sm break-words text-muted-foreground">
            Your value. Read as {st.value}
          </span>
        ) : null}
        {showSource ? (
          <RowSource caseId={caseId} sha256={st.evidence_sha256 ?? null} />
        ) : null}
      </div>
      {decided || target !== undefined ? (
        <span />
      ) : editing ? (
        <Button
          variant="ghost"
          size="sm"
          disabled={disabled}
          onClick={() => onEdit(undefined)}
        >
          Keep as read
        </Button>
      ) : (
        <Button
          variant="outline"
          size="sm"
          disabled={disabled}
          aria-label={`Edit ${label}: ${value}`}
          onClick={() => {
            setAsked(true)
            onEdit(st.value)
          }}
        >
          Edit
        </Button>
      )}
    </li>
  )
}

function RowSource({
  caseId,
  sha256,
}: {
  caseId: string
  sha256: string | null
}) {
  const source = useSource(caseId, sha256)
  return (
    <span className="truncate text-xs text-muted-foreground">
      {sha256 === null
        ? "No source on record"
        : source.data
          ? `From ${sourceName(source.data)}`
          : "From another file"}
    </span>
  )
}
