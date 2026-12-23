import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  decideProposalsMutation,
  listDecisionsQueryKey,
  listProposalsQueryKey,
  undoDecisionMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { DecisionOut, ProposalOut } from "@/api/gen/types.gen"
import { invalidateGraph } from "@/features/entities/invalidate"
import { schemaLabel } from "@/features/graph/model"
import { Key } from "./key"
import { choiceOf, NO_DRAFT, type Draft } from "./model"

export type Action = DecisionOut["action"]

/** Why the last attempt on a proposal, or on undoing a decision, was refused, by its id. */
export type Refusals = Record<string, string>

const without = (from: Refusals, ids: string[]): Refusals =>
  Object.fromEntries(Object.entries(from).filter(([id]) => !ids.includes(id)))

function said(decision: DecisionOut): string {
  const done = decision.action === "accept" ? "Accepted" : "Rejected"
  const chosen = decision.proposals.filter((p) => !p.came_along)
  const along = decision.proposals.length - chosen.length
  const what =
    chosen.length === 1
      ? chosen[0].caption || schemaLabel(chosen[0].entity_schema)
      : `${chosen.length} proposals`
  return along
    ? `${done} ${what}, with ${along} it links to`
    : `${done} ${what}`
}

/**
 * Accept, reject and undo (UI-014). Each stays pending until the lists have been read again, so nothing
 * is decided twice.
 */
export function useDecisions({
  caseId,
  made,
  setMade,
  onDecided,
  onUndone,
}: {
  caseId: string
  /** What was decided since the page was opened, the last one at the end: Z takes that back. */
  made: string[]
  setMade: React.Dispatch<React.SetStateAction<string[]>>
  onDecided: (decision: DecisionOut) => void
  onUndone: (proposalIds: string[]) => void
}) {
  const queryClient = useQueryClient()
  const [refusals, setRefusals] = React.useState<Refusals>({})

  const refresh = () => {
    const path = { case_id: caseId }
    return Promise.all([
      queryClient.invalidateQueries({
        queryKey: listProposalsQueryKey({ path }),
      }),
      queryClient.invalidateQueries({
        queryKey: listDecisionsQueryKey({ path }),
      }),
      invalidateGraph(queryClient),
    ])
  }

  const undo = useMutation({
    ...undoDecisionMutation(),
    onSuccess: async (done) => {
      setRefusals((r) => without(r, [done.id]))
      const n = done.proposal_ids.length
      toast.success(
        `Taken back: ${n} ${n === 1 ? "proposal waits" : "proposals wait"} again`,
        {
          id: done.id,
          action: undefined,
          description: done.unmerged
            ? `${done.unmerged} ${done.unmerged === 1 ? "merge was" : "merges were"} undone with it.`
            : undefined,
        }
      )
      await refresh()
      setMade((ids) => ids.filter((id) => id !== done.id))
      onUndone(done.proposal_ids)
    },
    onError: (e, { path }) => {
      const why = errorMessage(e)
      setRefusals((r) => ({ ...r, [path.decision_id]: why }))
      toast.error("This can't be undone", {
        id: path.decision_id,
        action: undefined,
        description: why.charAt(0).toUpperCase() + why.slice(1),
        duration: 10_000,
      })
      // It may have been undone elsewhere.
      void refresh()
    },
  })

  const decide = useMutation({
    ...decideProposalsMutation(),
    onSuccess: async ({ decision, refused }) => {
      setMade((ids) => [...ids, decision.id])
      setRefusals((r) => ({
        ...without(
          r,
          decision.proposals.map((p) => p.id)
        ),
        ...Object.fromEntries(refused.map((p) => [p.id, p.detail])),
      }))
      toast.success(said(decision), {
        id: decision.id,
        description: refused.length
          ? `${refused.length} ${refused.length === 1 ? "wasn't" : "weren't"}. Open ${refused.length === 1 ? "it" : "them"} to see why.`
          : undefined,
        action: {
          label: (
            <span className="flex items-center gap-1.5">
              Undo
              <Key name="Z" />
            </span>
          ),
          onClick: () => undo.mutate({ path: { decision_id: decision.id } }),
        },
      })
      await refresh()
      onDecided(decision)
    },
    onError: (e, { body }) => {
      const why = errorMessage(e)
      // Said beside the proposal; a toast too, since the operator may have moved on.
      if (body.proposals.length === 1)
        setRefusals((r) => ({ ...r, [body.proposals[0].id]: why }))
      toast.error(why)
      void refresh()
    },
  })

  return {
    pending: decide.isPending || undo.isPending,
    refusals,
    last: made.at(-1),
    decide: (
      action: Action,
      proposals: ProposalOut[],
      drafts: Record<string, Draft>
    ) =>
      decide.mutate({
        path: { case_id: caseId },
        body: {
          action,
          proposals: proposals.map((p) =>
            action === "accept"
              ? choiceOf(p, drafts[p.id] ?? NO_DRAFT)
              : { id: p.id }
          ),
        },
      }),
    undo: (decisionId: string) =>
      undo.mutate({ path: { decision_id: decisionId } }),
  }
}
