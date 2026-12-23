import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  acceptProposalMutation,
  confirmCandidateMutation,
  decideClueMutation,
  listProposalsQueryKey,
  rejectCandidateMutation,
  rejectProposalMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CandidateView,
  CaseInvestigationView,
  ClueView,
  ProposalOut,
} from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { invalidateGraph } from "@/features/entities/invalidate"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import {
  candidateName,
  centreOf,
  clueName,
  constraintName,
  eliminatedBy,
  formatDistance,
  formatLatLon,
  markOf,
} from "@/features/geolocate/model"
import { inputClass, useGeointMutation } from "@/features/geolocate/parts"
import { readAccuracy } from "@/features/geolocate/references"
import { schemaLabel } from "@/features/graph/model"
import { shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  acceptedWith,
  namedBy,
  propertyName,
  type Decision,
  type Finding,
  type Named,
} from "./model"

// What the agent found, each waiting for the operator (AI-001, AI-002): things and links for the
// graph, places, and hints on place and time. The list of open proposals is all the API has, so what
// was decided here is kept by the page to go on showing it.

export type Decided = ReadonlyMap<
  string,
  { proposal: ProposalOut; how: Decision }
>

type Shared = {
  investigation: CaseInvestigationView
  hints: ClueView[]
  /** All open proposals of this investigation. */
  open: ProposalOut[]
  decided: Decided
  onDecided: (proposals: ProposalOut[], how: Decision) => void
}

export function FindingCard({
  finding,
  ...shared
}: { finding: Finding } & Shared) {
  switch (finding.kind) {
    case "proposal":
      return <ProposalFinding proposal={finding.proposal} {...shared} />
    case "place":
      return <PlaceFinding place={finding.place} {...shared} />
    case "hint":
      return <HintFinding hint={finding.hint} {...shared} />
  }
}

function Card({
  name,
  mark,
  open,
  children,
  actions,
}: {
  name: string
  mark: "not_checked" | "checked" | "ruled_out"
  open: boolean
  children: React.ReactNode
  actions?: React.ReactNode
}) {
  return (
    <article
      aria-label={name}
      className={cn(
        "flex flex-wrap items-start gap-x-4 gap-y-2.5 rounded-lg border bg-card px-4 py-3",
        open && "border-dashed border-ai/60"
      )}
    >
      <div className="flex min-w-0 flex-[1_1_18rem] flex-col gap-1.5">
        <StateMark state={mark} className="self-start" />
        {children}
      </div>
      {actions ? <div className="flex gap-2">{actions}</div> : null}
    </article>
  )
}

function Quote({ caseId, quote, sha256 }: { caseId: string } & Named) {
  return (
    <blockquote className="border-l-2 border-ai/40 pl-2.5 text-sm break-words text-text-secondary">
      “{quote}”
      {sha256 ? (
        <>
          {" "}
          <EvidenceLink
            caseId={caseId}
            sha256={sha256}
            className="font-mono text-xs text-accent-foreground hover:underline"
          >
            {shortHash(sha256)}
          </EvidenceLink>
        </>
      ) : null}
    </blockquote>
  )
}

// ---------- for the graph ----------

function ProposalFinding({
  proposal,
  investigation: inv,
  open,
  decided,
  onDecided,
}: { proposal: ProposalOut } & Shared) {
  const queryClient = useQueryClient()
  const caseId = inv.case_id
  const refresh = () =>
    Promise.all([
      queryClient.invalidateQueries({
        queryKey: listProposalsQueryKey({ path: { case_id: caseId } }),
      }),
      invalidateGraph(queryClient),
    ])
  const onError = (e: unknown) => {
    toast.error(errorMessage(e))
    // It may have been decided on elsewhere.
    void refresh()
  }
  const taken = acceptedWith(proposal, open)
  const accept = useMutation({
    ...acceptProposalMutation(),
    onSuccess: () => {
      onDecided(taken, "accepted")
      return refresh()
    },
    onError,
  })
  const reject = useMutation({
    ...rejectProposalMutation(),
    onSuccess: () => {
      onDecided([proposal], "rejected")
      return refresh()
    },
    onError,
  })
  const how = decided.get(proposal.id)?.how
  const pending = accept.isPending || reject.isPending
  const with_ = taken.slice(1).map((p) => p.caption)
  const name = proposal.caption || schemaLabel(proposal.entity_schema)

  return (
    <Card
      name={name}
      mark={
        how === "accepted"
          ? "checked"
          : how === "rejected"
            ? "ruled_out"
            : "not_checked"
      }
      open={!how}
      actions={
        how ? null : (
          <>
            <Button
              variant="outline"
              disabled={pending}
              aria-label={`Accept ${name}`}
              onClick={() =>
                accept.mutate({ path: { proposal_id: proposal.id }, body: {} })
              }
            >
              Accept
            </Button>
            <Button
              variant="outline"
              disabled={pending}
              aria-label={`Reject ${name}`}
              onClick={() =>
                reject.mutate({ path: { proposal_id: proposal.id } })
              }
            >
              Reject
            </Button>
          </>
        )
      }
    >
      <h3 className="break-words">
        <span
          className={cn("font-medium", how === "rejected" && "line-through")}
        >
          {name}
        </span>{" "}
        <span className="text-sm text-muted-foreground">
          {name === schemaLabel(proposal.entity_schema)
            ? null
            : schemaLabel(proposal.entity_schema)}
          {proposal.entity_live && !how ? ", more on one in the graph" : ""}
        </span>
      </h3>
      <ul className="flex flex-col gap-2">
        {proposal.statements.map((st, i) => {
          const quote = st.ai_meta?.quote
          const next = proposal.statements[i + 1]
          // One passage often holds several values: it stands once, under the last of them.
          const again =
            next?.ai_meta?.quote === quote &&
            next?.evidence_sha256 === st.evidence_sha256
          return (
            <li key={st.id} className="flex flex-col gap-0.5">
              <span className="text-sm break-words">
                <span className="text-muted-foreground">
                  {propertyName(st.prop)}:
                </span>{" "}
                {proposal.targets[st.value] ?? st.value}
              </span>
              {typeof quote === "string" && quote && !again ? (
                <Quote
                  caseId={caseId}
                  quote={quote}
                  sha256={st.evidence_sha256}
                />
              ) : null}
            </li>
          )
        })}
      </ul>
      {how ? (
        how === "accepted" ? (
          <Link
            to="/cases/$caseId/graph"
            params={{ caseId }}
            search={{ root: proposal.entity_id }}
            className="self-start text-sm text-accent-foreground hover:underline"
          >
            Open it in the graph
          </Link>
        ) : null
      ) : (
        <p className="text-sm text-muted-foreground">
          {with_.length
            ? `Accepting it also accepts ${with_.join(", ")}. `
            : null}
          <Link
            to="/cases/$caseId/proposals"
            params={{ caseId }}
            className="text-accent-foreground underline underline-offset-2"
          >
            Change it or accept a part
          </Link>
        </p>
      )}
    </Card>
  )
}

// ---------- places ----------

function PlaceFinding({
  place,
  investigation: inv,
  hints,
}: { place: CandidateView } & Shared) {
  const [confirming, setConfirming] = React.useState(false)
  const reject = useGeointMutation(inv.id, rejectCandidateMutation())
  const centre = centreOf(place.geom)
  const named = namedBy(place, hints)
  const mark = markOf(place.status)
  const over = inv.status === "closed" || inv.status === "confirmed"
  const open = place.status === "proposed"
  const name = candidateName(place)
  const out = place.eliminated_by ? eliminatedBy(place.eliminated_by) : null
  const against = out && hints.find((h) => h.id === out.clueId)

  return (
    <Card
      name={name}
      mark={mark}
      open={open}
      actions={
        open && !over ? (
          <>
            <Button
              variant="outline"
              aria-label={`Confirm ${name}`}
              onClick={() => setConfirming(true)}
            >
              Confirm…
            </Button>
            <Button
              variant="outline"
              aria-label={`Reject ${name}`}
              disabled={reject.isPending}
              onClick={() =>
                reject.mutate({ path: { candidate_id: place.id }, body: {} })
              }
            >
              Reject
            </Button>
          </>
        ) : null
      }
    >
      <h3 className="break-words">
        <span
          className={cn("font-medium", mark === "ruled_out" && "line-through")}
        >
          {name}
        </span>{" "}
        <span className="text-sm text-muted-foreground">
          Place
          {centre ? `, ${formatLatLon(centre)}` : ""}
          {place.radius_m ? `, within ${formatDistance(place.radius_m)}` : ""}
        </span>
      </h3>
      {place.reasoning ? (
        <p className="text-sm break-words whitespace-pre-line text-text-secondary">
          {place.reasoning}
        </p>
      ) : null}
      {named ? <Quote caseId={inv.case_id} {...named} /> : null}
      {out ? (
        <p className="text-sm break-words text-text-secondary">
          Ruled out: {constraintName(out.kind)}
          {against ? ` (${clueName(against)})` : ""}
        </p>
      ) : null}
      {place.entity_id ? (
        <Link
          to="/cases/$caseId/graph"
          params={{ caseId: inv.case_id }}
          search={{ root: place.entity_id }}
          className="self-start text-sm text-accent-foreground hover:underline"
        >
          Open it in the graph
        </Link>
      ) : null}
      {confirming ? (
        <ConfirmPlace
          place={place}
          investigation={inv}
          named={named}
          onClose={() => setConfirming(false)}
        />
      ) : null}
    </Card>
  )
}

/** GEO-026: there is no picture to compare, so the words that name the place are what is checked. */
function ConfirmPlace({
  place,
  investigation: inv,
  named,
  onClose,
}: {
  place: CandidateView
  investigation: CaseInvestigationView
  named: Named | null
  onClose: () => void
}) {
  const queryClient = useQueryClient()
  const [accuracy, setAccuracy] = React.useState(
    place.radius_m ? String(place.radius_m) : ""
  )
  const { value, invalid } = readAccuracy(accuracy)
  const confirm = useGeointMutation(inv.id, confirmCandidateMutation(), () => {
    toast.success("Place confirmed and added to the graph")
    void invalidateGraph(queryClient)
    onClose()
  })
  const centre = centreOf(place.geom)
  const text = inv.subject_kind === "text"
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault()
            if (!invalid)
              confirm.mutate({
                path: { candidate_id: place.id },
                body: { accuracy_m: value },
              })
          }}
        >
          <DialogHeader>
            <DialogTitle>Confirm {candidateName(place)}?</DialogTitle>
            <DialogDescription>
              {centre ? `${formatLatLon(centre)} is` : "It is"} saved to the
              graph as the location of{" "}
              {text
                ? "the text this investigation started from"
                : "the evidence that names it"}
              , with you as the source. There is no picture to compare here, so
              check the words and the coordinates yourself.
            </DialogDescription>
          </DialogHeader>
          {named ? <Quote caseId={inv.case_id} {...named} /> : null}
          <label className="flex flex-col gap-1 text-base font-medium">
            Accuracy in metres
            <input
              inputMode="decimal"
              value={accuracy}
              aria-invalid={invalid}
              onChange={(e) => setAccuracy(e.target.value)}
              className={cn(inputClass, "font-mono tabular-nums")}
            />
          </label>
          {invalid ? (
            <p role="alert" className="text-destructive">
              Accuracy: a number of metres above 0, or empty.
            </p>
          ) : null}
          <p className="text-text-secondary">
            An investigation holds one confirmed place, so this ends it. What
            else it found stays here for you to decide on.
          </p>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={invalid || confirm.isPending}>
              Confirm the place
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

// ---------- hints on place and time ----------

function HintFinding({
  hint,
  investigation: inv,
}: { hint: ClueView } & Shared) {
  const decide = useGeointMutation(inv.id, decideClueMutation())
  const mark = markOf(hint.status)
  const open = hint.status === "proposed"
  const name = clueName(hint)
  const quote = hint.value.quote
  const answer = (status: "accepted" | "rejected") =>
    decide.mutate({ path: { clue_id: hint.id }, body: { status } })
  return (
    <Card
      name={name}
      mark={mark}
      open={open}
      actions={
        open && inv.status !== "closed" ? (
          <>
            <Button
              variant="outline"
              disabled={decide.isPending}
              aria-label={`Accept ${name}`}
              onClick={() => answer("accepted")}
            >
              Accept
            </Button>
            <Button
              variant="outline"
              disabled={decide.isPending}
              aria-label={`Reject ${name}`}
              onClick={() => answer("rejected")}
            >
              Reject
            </Button>
          </>
        ) : null
      }
    >
      <h3 className="break-words">
        <span
          className={cn("font-medium", mark === "ruled_out" && "line-through")}
        >
          {name}
        </span>{" "}
        <span className="text-sm text-muted-foreground">
          Hint on place or time
        </span>
      </h3>
      {typeof quote === "string" && quote ? (
        <Quote
          caseId={inv.case_id}
          quote={quote}
          sha256={hint.evidence_sha256}
        />
      ) : null}
    </Card>
  )
}
