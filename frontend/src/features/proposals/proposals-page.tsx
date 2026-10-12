import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  acceptProposalMutation,
  listEntitiesQueryKey,
  listProposalsOptions,
  listProposalsQueryKey,
  rejectProposalMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { ProposalOut, ProposedStatement } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { shortHash } from "@/lib/format"

/** AI-002: the "AI draft" mark, violet, with the model and prompt version next to it. */
export function AiDraftBadge({
  model,
  prompt,
}: {
  model?: string | null
  prompt?: string | null
}) {
  return (
    <span className="inline-flex flex-wrap items-center gap-2 text-[13px]">
      <span className="rounded-md bg-ai-muted px-1.5 py-0.5 font-medium text-ai">
        AI draft
      </span>
      {model ? (
        <span className="font-mono text-[12px] text-muted-foreground">
          {model}
          {prompt ? ` · ${prompt}` : ""}
        </span>
      ) : null}
    </span>
  )
}

type Citation = { quote?: string; start?: number; end?: number }

function citationOf(st: ProposedStatement): Citation {
  const meta = (st.ai_meta ?? {}) as Citation
  return { quote: meta.quote, start: meta.start, end: meta.end }
}

/** Property names as words: `birthDate` → "birth date". */
function propLabel(prop: string) {
  return prop.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase()
}

// AI-001: everything an extraction found waits here until the operator accepts, edits or rejects it.
export function ProposalsPage({ caseId }: { caseId: string }) {
  const proposals = useQuery(
    listProposalsOptions({ path: { case_id: caseId } })
  )

  if (proposals.isPending) return <Skeleton className="h-40" />
  if (proposals.isError)
    return (
      <p className="text-destructive">
        Couldn't load proposals: {errorMessage(proposals.error)}
      </p>
    )
  if (!proposals.data.items.length)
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
      </Empty>
    )
  return (
    <div className="flex max-w-[960px] flex-col gap-5">
      <p className="text-muted-foreground">
        {proposals.data.items.length} to review. Each line quotes the passage it
        came from. Nothing here is in the graph until you accept it.
      </p>
      {proposals.data.items.map((p) => (
        <ProposalCard key={p.id} caseId={caseId} proposal={p} />
      ))}
    </div>
  )
}

function ProposalCard({
  caseId,
  proposal,
}: {
  caseId: string
  proposal: ProposalOut
}) {
  const queryClient = useQueryClient()
  const [chosen, setChosen] = React.useState<Set<number>>(
    () => new Set(proposal.statements.map((st) => st.id))
  )
  const [edits, setEdits] = React.useState<Record<number, string>>({})
  const refresh = () => {
    void queryClient.invalidateQueries({
      queryKey: listProposalsQueryKey({ path: { case_id: caseId } }),
    })
    void queryClient.invalidateQueries({
      queryKey: listEntitiesQueryKey({ path: { case_id: caseId } }),
    })
  }
  const accept = useMutation({
    ...acceptProposalMutation(),
    onSuccess: (entity) => {
      toast.success(`Added ${entity.caption} to the graph`)
      refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const reject = useMutation({
    ...rejectProposalMutation(),
    onSuccess: () => {
      toast.success("Proposal rejected")
      refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const pending = accept.isPending || reject.isPending
  const blankEdit = Object.entries(edits).some(
    ([id, value]) => chosen.has(Number(id)) && !value.trim()
  )
  const toggle = (id: number) =>
    setChosen((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  const evidence = proposal.statements.find(
    (st) => st.evidence_sha256
  )?.evidence_sha256
  const headingId = `proposal-${proposal.id}`

  return (
    <article
      aria-labelledby={headingId}
      className="flex flex-col gap-4 rounded-xl border bg-card p-5"
    >
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h2 id={headingId} className="text-base font-semibold">
            {proposal.caption}{" "}
            <span className="font-normal text-muted-foreground">
              {proposal.entity_schema}
            </span>
          </h2>
          <AiDraftBadge model={proposal.model} prompt={proposal.prompt} />
        </div>
        <div className="flex flex-col items-end gap-1 text-[13px] text-muted-foreground">
          <Time value={proposal.created_at} />
          {proposal.entity_live ? (
            <span>Adds to an entity already in the graph</span>
          ) : null}
          {evidence ? (
            <Link
              to="/cases/$caseId/evidence"
              params={{ caseId }}
              search={{ sha: evidence }}
              className="font-mono text-[12px] hover:text-foreground hover:underline"
            >
              from {shortHash(evidence)}
            </Link>
          ) : null}
        </div>
      </header>
      <ul className="flex flex-col">
        {proposal.statements.map((st) => (
          <StatementRow
            key={st.id}
            statement={st}
            target={
              st.prop_type === "entity" ? proposal.targets[st.value] : undefined
            }
            checked={chosen.has(st.id)}
            onToggle={() => toggle(st.id)}
            edit={edits[st.id]}
            onEdit={(value) =>
              setEdits((prev) => {
                const next = { ...prev }
                if (value === undefined) delete next[st.id]
                else next[st.id] = value
                return next
              })
            }
            disabled={pending}
          />
        ))}
      </ul>
      <footer className="flex flex-wrap items-center gap-2 border-t pt-4">
        <Button
          size="sm"
          disabled={pending || chosen.size === 0 || blankEdit}
          onClick={() => {
            const ids = [...chosen]
            const changed = Object.fromEntries(
              Object.entries(edits).filter(([id]) => chosen.has(Number(id)))
            )
            accept.mutate({
              path: { proposal_id: proposal.id },
              body: { statement_ids: ids, edits: changed },
            })
          }}
        >
          {chosen.size === proposal.statements.length
            ? "Accept"
            : `Accept ${chosen.size} of ${proposal.statements.length}`}
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={pending}
          onClick={() => reject.mutate({ path: { proposal_id: proposal.id } })}
        >
          Reject
        </Button>
        <span className="text-[12.5px] text-muted-foreground">
          {blankEdit ? "An edited value can't be empty. " : null}
          Unticked lines are rejected. An edited value is saved as yours, citing
          the same evidence.
        </span>
      </footer>
    </article>
  )
}

function StatementRow({
  statement: st,
  target,
  checked,
  onToggle,
  edit,
  onEdit,
  disabled,
}: {
  statement: ProposedStatement
  target?: string
  checked: boolean
  onToggle: () => void
  edit?: string
  onEdit: (value: string | undefined) => void
  disabled: boolean
}) {
  const cite = citationOf(st)
  const link = st.prop_type === "entity"
  const id = `st-${st.id}`
  return (
    <li className="grid grid-cols-[auto_8.5rem_1fr_auto] items-start gap-x-3 gap-y-1 border-t py-2.5 first:border-t-0">
      <input
        id={id}
        type="checkbox"
        className="mt-1 size-4 accent-primary"
        checked={checked}
        disabled={disabled}
        onChange={onToggle}
      />
      <label htmlFor={id} className="pt-0.5 text-muted-foreground">
        {propLabel(st.prop)}
      </label>
      <div className="flex min-w-0 flex-col gap-1">
        {edit !== undefined ? (
          <Input
            aria-label={`New value for ${propLabel(st.prop)}`}
            value={edit}
            onChange={(e) => onEdit(e.target.value)}
            disabled={disabled}
          />
        ) : (
          <span className="font-medium break-words">
            {link ? (target ?? st.value) : st.value}
          </span>
        )}
        {cite.quote ? (
          <blockquote className="border-l-2 border-ai/40 pl-2.5 text-[13px] text-muted-foreground">
            “{cite.quote}”
          </blockquote>
        ) : null}
      </div>
      {link ? (
        <span />
      ) : edit !== undefined ? (
        <Button
          variant="ghost"
          size="sm"
          disabled={disabled}
          onClick={() => onEdit(undefined)}
        >
          Undo edit
        </Button>
      ) : (
        <Button
          variant="ghost"
          size="sm"
          disabled={disabled}
          aria-label={`Edit ${propLabel(st.prop)}`}
          onClick={() => onEdit(st.value)}
        >
          Edit
        </Button>
      )}
    </li>
  )
}
