import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createCaseInvestigationMutation,
  getCaseOptions,
  getEvidenceOptions,
  listCaseInvestigationsOptions,
  listCaseInvestigationsQueryKey,
  listEvidenceOptions,
  runAgentMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseInvestigationView, EvidenceOut } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { needsYou } from "@/features/geolocate/model"
import { inputClass } from "@/features/geolocate/parts"
import { hasText } from "@/features/proposals/extract-button"
import { useHostedName } from "@/hooks/use-hosted-name"
import { shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import { caseStatusText } from "./model"

const MAX_GOAL = 4000

/** AI-009: start a case investigation from a goal, a text of the case or both, and the ones there are. */
export function InvestigationsPage({
  caseId,
  goal,
  sha,
}: {
  caseId: string
  /** What to fill in, from the question box. */
  goal?: string
  /** The text to start from, from an item of evidence. */
  sha?: string
}) {
  const found = useQuery(
    listCaseInvestigationsOptions({ path: { case_id: caseId } })
  )
  return (
    <div className="flex max-w-[1000px] flex-col gap-5">
      <StartForm
        key={`${goal ?? ""} ${sha ?? ""}`}
        caseId={caseId}
        goal={goal}
        sha={sha}
      />
      {found.isPending ? (
        <Skeleton className="h-40" />
      ) : found.isError ? (
        <p role="alert" className="text-destructive">
          Couldn't load the investigations: {errorMessage(found.error)}
        </p>
      ) : found.data.items.length ? (
        <section
          aria-label="Investigations"
          className="overflow-hidden rounded-xl border bg-card"
        >
          <ul className="divide-y">
            {found.data.items.map((inv) => (
              <li key={inv.id}>
                <Row investigation={inv} />
              </li>
            ))}
          </ul>
        </section>
      ) : (
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyTitle>No investigations yet</EmptyTitle>
            <EmptyDescription>
              Say what to find out. The agent proposes how, and nothing is
              looked up until you approve it.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      )}
    </div>
  )
}

function Row({ investigation: inv }: { investigation: CaseInvestigationView }) {
  const text = caseStatusText(inv)
  return (
    <Link
      to="/cases/$caseId/investigations/$investigationId"
      params={{ caseId: inv.case_id, investigationId: inv.id }}
      className="flex flex-wrap items-baseline gap-x-4 gap-y-0.5 px-5 py-3 hover:bg-accent"
    >
      <span className="min-w-0 flex-[1_1_300px] font-medium break-words">
        {inv.title}
      </span>
      {needsYou(inv) ? (
        <StateMark state="needs_you" label={text} />
      ) : inv.status === "confirmed" ? (
        <StateMark state="checked" label="Place confirmed by you" />
      ) : (
        <span className="text-sm text-muted-foreground">{text}</span>
      )}
      <Time value={inv.updated_at} className="text-sm text-muted-foreground" />
    </Link>
  )
}

const itemName = (e: EvidenceOut) =>
  e.original_name || e.source_url || shortHash(e.sha256)

function StartForm({
  caseId,
  goal: given = "",
  sha: chosen = "",
}: {
  caseId: string
  goal?: string
  sha?: string
}) {
  const id = React.useId()
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const model = useHostedName()
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const [goal, setGoal] = React.useState(given)
  const [sha, setSha] = React.useState(chosen)
  const evidence = useQuery(
    listEvidenceOptions({ path: { case_id: caseId }, query: { limit: 200 } })
  )
  const texts = (evidence.data?.items ?? []).filter((e) => hasText(e.mime))
  const listed = texts.some((e) => e.sha256 === chosen)
  // It may be a picture with words in it, or older than the newest 200.
  const other = useQuery({
    ...getEvidenceOptions({
      path: { sha256: chosen },
      query: { case_id: caseId },
    }),
    enabled: Boolean(chosen) && evidence.isSuccess && !listed,
  })
  const run = useMutation(runAgentMutation())
  const create = useMutation({
    ...createCaseInvestigationMutation(),
    onSuccess: async (inv) => {
      // It is there now. If it can't start, its own screen says so and has the button.
      try {
        await run.mutateAsync({ path: { investigation_id: inv.id } })
      } catch (e) {
        toast.error(`It was opened but didn't start: ${errorMessage(e)}`)
      }
      void queryClient.invalidateQueries({
        queryKey: listCaseInvestigationsQueryKey({ path: { case_id: caseId } }),
      })
      await navigate({
        to: "/cases/$caseId/investigations/$investigationId",
        params: { caseId, investigationId: inv.id },
      })
    },
  })
  const policy = kase.data?.llm_policy
  const archived = kase.data?.status === "archived"
  const closed = archived || (policy !== undefined && policy !== "hosted")
  const pending = create.isPending || run.isPending
  const ready = Boolean(goal.trim() || sha) && !closed && !pending

  return (
    <form
      aria-label="New investigation"
      className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
      onSubmit={(e) => {
        e.preventDefault()
        if (!ready) return
        create.mutate({
          path: { case_id: caseId },
          body: { goal: goal.trim(), ...(sha ? { subject_sha256: sha } : {}) },
        })
      }}
    >
      <label htmlFor={`${id}-goal`} className="text-lg font-semibold">
        What should it find out?
      </label>
      <Textarea
        id={`${id}-goal`}
        rows={3}
        maxLength={MAX_GOAL}
        value={goal}
        disabled={closed}
        placeholder="Who runs these domains, and were they set up together?"
        onChange={(e) => setGoal(e.target.value)}
      />
      <div className="flex flex-col gap-1.5">
        <label htmlFor={`${id}-text`} className="text-sm font-medium">
          Start from a text of the case
        </label>
        <select
          id={`${id}-text`}
          value={sha}
          disabled={closed}
          onChange={(e) => setSha(e.target.value)}
          className={cn(inputClass, "max-w-xl")}
        >
          <option value="">No text, only what you wrote above</option>
          {chosen && !listed ? (
            <option value={chosen}>
              {other.data ? itemName(other.data) : shortHash(chosen)}
            </option>
          ) : null}
          {texts.map((e) => (
            <option key={e.sha256} value={e.sha256}>
              {itemName(e)}
            </option>
          ))}
        </select>
        {evidence.isError ? (
          <span role="alert" className="text-sm text-destructive">
            Couldn't load the case's texts: {errorMessage(evidence.error)}
          </span>
        ) : null}
        {sha && !goal.trim() ? (
          <span className="text-sm text-muted-foreground">
            With nothing written above, it finds out where and when what the
            text tells of happened.
          </span>
        ) : null}
      </div>
      <div className="flex flex-wrap items-center gap-3">
        <Button type="submit" disabled={!ready}>
          {pending ? <Spinner /> : null}
          Start
        </Button>
        <p className="min-w-0 flex-[1_1_20rem] text-sm text-muted-foreground">
          {archived ? (
            "This case is archived. Reopen it to start one."
          ) : closed ? (
            <>
              {policy === "disabled"
                ? "AI is off for this case, so nothing can be started."
                : "This case is only for the local model, which can't run an investigation."}{" "}
              <Link
                to="/cases/$caseId"
                params={{ caseId }}
                className="text-accent-foreground underline underline-offset-2"
              >
                Change it on the overview
              </Link>
              .
            </>
          ) : (
            `${model} reads what the case has and proposes a plan. That is sent there and costs money, up to the budget on the next screen. Lookups start once you approve the plan.`
          )}
        </p>
      </div>
      {create.error ? (
        <p role="alert" className="text-destructive">
          {errorMessage(create.error)}
        </p>
      ) : null}
    </form>
  )
}
