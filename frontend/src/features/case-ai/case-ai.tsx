import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { PlayIcon, SparklesIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  latestSuggestionsOptions,
  latestSuggestionsQueryKey,
  latestSummaryOptions,
  latestSummaryQueryKey,
  listJobsQueryKey,
  suggestNextStepsMutation,
  summariseCaseMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CaseCitation,
  CaseOut,
  NextStepOut,
  SummaryPoint,
} from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { StatusBadge, type Status } from "@/components/status-badge"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { shortHash } from "@/lib/format"

import { AiDraftBadge } from "@/features/proposals/proposals-page"

import { CaseAiUsage } from "./ai-usage"

const section = "flex flex-col gap-3.5 rounded-xl border bg-card px-6 py-5"
const POLL_MS = 2000

function aiOff(kase: CaseOut) {
  return kase.llm_policy !== "hosted" && kase.llm_policy !== "local_only"
}

/** AI-003: the case's newest summary, every point with the facts it cites; Generate starts a new one. */
export function CaseSummaryCard({ kase }: { kase: CaseOut }) {
  const caseId = kase.id
  const queryClient = useQueryClient()
  const path = { case_id: caseId }
  const latest = useQuery({
    ...latestSummaryOptions({ path }),
    refetchInterval: (q) => (q.state.data?.pending_job_id ? POLL_MS : false),
  })
  const start = useMutation({
    ...summariseCaseMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({
        queryKey: latestSummaryQueryKey({ path }),
      })
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path }),
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const summary = latest.data?.latest
  const pending = Boolean(latest.data?.pending_job_id) || start.isPending

  return (
    <section className={section} aria-labelledby="ai-summary">
      <CardHeader
        id="ai-summary"
        title="Summary"
        model={summary?.model}
        prompt={summary?.prompt}
      />
      <FocusForm
        label="Summary focus"
        action={summary ? "Regenerate" : "Summarise case"}
        disabled={aiOff(kase)}
        pending={pending}
        onSubmit={(focus) => start.mutate({ path, body: { focus } })}
      />
      {aiOff(kase) ? (
        <AiOffHint />
      ) : (
        <CaseAiUsage caseId={caseId} pending={pending} />
      )}
      {latest.isPending ? (
        <Skeleton className="h-24" />
      ) : latest.isError ? (
        <p className="text-sm text-destructive">
          Couldn't load the summary: {errorMessage(latest.error)}
        </p>
      ) : !summary ? (
        <p className="text-muted-foreground">
          No summary yet. The model reads the graph and your notes, and every
          point it makes cites the facts behind it.
        </p>
      ) : (
        <div className="flex flex-col gap-4">
          {summary.sections.length === 0 ? (
            <p className="text-muted-foreground">
              The model found nothing it could back with a fact of the case.
            </p>
          ) : null}
          {summary.sections.map((s, i) => (
            <div key={i} className="flex flex-col gap-1.5">
              <h3 className="text-sm font-semibold">{s.title}</h3>
              <Points caseId={caseId} points={s.points} />
            </div>
          ))}
          {summary.open_questions.length ? (
            <div className="flex flex-col gap-1.5">
              <h3 className="text-sm font-semibold">Open questions</h3>
              <Points caseId={caseId} points={summary.open_questions} />
            </div>
          ) : null}
          <p className="text-[13px] text-muted-foreground">
            {summary.focus ? `Focus: ${summary.focus}. ` : ""}
            Read {summary.entities} of {summary.entities_total} entities and{" "}
            {summary.notes} of {summary.notes_total} notes
            {summary.truncated ? " (the rest didn't fit)" : ""}. Generated{" "}
            <Time value={summary.created_at} />.
          </p>
        </div>
      )}
    </section>
  )
}

/** AI-004: runs the model picked from the case's unrun pivots, each started with one click. */
export function NextStepsCard({ kase }: { kase: CaseOut }) {
  const caseId = kase.id
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const path = { case_id: caseId }
  const latest = useQuery({
    ...latestSuggestionsOptions({ path }),
    // Also while a run started from a suggestion is still going, so its status moves on.
    refetchInterval: (q) =>
      q.state.data?.pending_job_id ||
      q.state.data?.latest?.suggestions.some(
        (s) => s.started_status === "queued" || s.started_status === "running"
      )
        ? POLL_MS
        : false,
  })
  const refresh = () => {
    void queryClient.invalidateQueries({
      queryKey: latestSuggestionsQueryKey({ path }),
    })
    void queryClient.invalidateQueries({ queryKey: listJobsQueryKey({ path }) })
  }
  const start = useMutation({
    ...suggestNextStepsMutation(),
    onSuccess: refresh,
    onError: (e) => toast.error(errorMessage(e)),
  })
  const run = useMutation({
    ...createJobMutation(),
    onSuccess: (job, vars) => {
      refresh()
      const title =
        latest.data?.latest?.suggestions.find(
          (s) => s.adapter === vars.body.adapters[0]
        )?.title ?? "Job"
      toast.success(`Started ${title}`, {
        action: {
          label: "Open job",
          onClick: () =>
            void navigate({
              to: "/cases/$caseId/jobs/$jobId",
              params: { caseId, jobId: job.job_id },
            }),
        },
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const made = latest.data?.latest
  const pending = Boolean(latest.data?.pending_job_id) || start.isPending

  return (
    <section className={section} aria-labelledby="ai-next-steps">
      <CardHeader
        id="ai-next-steps"
        title="Suggested next steps"
        model={made?.model}
        prompt={made?.prompt}
      />
      <FocusForm
        label="Suggestion focus"
        action={made ? "Suggest again" : "Suggest next steps"}
        disabled={aiOff(kase)}
        pending={pending}
        onSubmit={(focus) => start.mutate({ path, body: { focus } })}
      />
      {aiOff(kase) ? <AiOffHint /> : null}
      {latest.isPending ? (
        <Skeleton className="h-24" />
      ) : latest.isError ? (
        <p className="text-sm text-destructive">
          Couldn't load suggestions: {errorMessage(latest.error)}
        </p>
      ) : !made ? (
        <p className="text-muted-foreground">
          No suggestions yet. The model picks from the tools that can run on
          this case's entities and haven't yet, and says why.
        </p>
      ) : !made.suggestions.length ? (
        <p className="text-muted-foreground">
          {made.options
            ? "The model found none of the tools on offer worth running."
            : "Nothing left to suggest: every tool that takes these entities has run or is off."}
        </p>
      ) : (
        <ul className="flex flex-col gap-2">
          {made.suggestions.map((s) => (
            <SuggestionRow
              key={`${s.adapter}:${JSON.stringify(s.input)}`}
              caseId={caseId}
              suggestion={s}
              noisyActions={kase.noisy_actions}
              running={
                run.isPending &&
                run.variables?.body.adapters[0] === s.adapter &&
                JSON.stringify(run.variables.body.input) ===
                  JSON.stringify(s.input)
              }
              busy={run.isPending}
              onRun={() =>
                run.mutate({
                  path,
                  body: { adapters: [s.adapter], input: s.input },
                })
              }
            />
          ))}
        </ul>
      )}
      {made ? (
        <p className="text-[13px] text-muted-foreground">
          {made.focus ? `Focus: ${made.focus}. ` : ""}
          Chosen from {made.options} possible{" "}
          {made.options === 1 ? "run" : "runs"}. Generated{" "}
          <Time value={made.created_at} />.
        </p>
      ) : null}
    </section>
  )
}

function SuggestionRow({
  caseId,
  suggestion: s,
  noisyActions,
  running,
  busy,
  onRun,
}: {
  caseId: string
  suggestion: NextStepOut
  noisyActions: boolean
  running: boolean
  busy: boolean
  onRun: () => void
}) {
  const blocked = !s.enabled
    ? (s.off_reason ?? "turned off")
    : s.noisy && !noisyActions
      ? "needs noisy actions on for this case"
      : null
  const value = /^[0-9a-f]{64}$/.test(s.value) ? shortHash(s.value) : s.value
  const [confirming, setConfirming] = React.useState(false)
  return (
    <li className="flex flex-col gap-2 rounded-lg border px-3 py-2.5">
      <div className="flex items-start gap-3">
        <div className="flex min-w-0 flex-1 flex-col">
          <span className="flex flex-wrap items-center gap-2 text-sm font-medium">
            {s.title}
            {s.noisy ? (
              // Fixed text, never the model's words: whether a run is noisy comes from the adapter.
              <span className="rounded-md bg-warning-muted px-1.5 py-0.5 text-[12px] font-medium text-warning">
                Noisy: visible to third parties
              </span>
            ) : null}
          </span>
          <span
            className="truncate font-mono text-[12px] text-muted-foreground"
            title={s.value}
          >
            {value}
            {s.caption ? ` · ${s.caption}` : ""}
          </span>
        </div>
        {s.started_job_id ? (
          <Link
            to="/cases/$caseId/jobs/$jobId"
            params={{ caseId, jobId: s.started_job_id }}
            className="shrink-0"
            aria-label={`Open the ${s.title} job`}
          >
            <StatusBadge status={(s.started_status ?? "queued") as Status} />
          </Link>
        ) : (
          <Button
            size="sm"
            variant="outline"
            aria-label={`Run ${s.title} on ${s.value}`}
            disabled={blocked !== null || busy}
            onClick={() => (s.noisy ? setConfirming(true) : onRun())}
          >
            {running ? <Spinner /> : <PlayIcon />}
            Run
          </Button>
        )}
      </div>
      <p className="text-sm">{s.why}</p>
      {s.citations.length ? (
        <Citations caseId={caseId} citations={s.citations} />
      ) : null}
      {blocked && !s.started_job_id ? (
        <span className="text-[12px] text-muted-foreground">
          Off: {blocked}
        </span>
      ) : null}
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title={`Run ${s.title}?`}
        description={`This run is visible to third parties beyond the source itself (${value}).`}
        confirmLabel="Run anyway"
        onConfirm={() => {
          setConfirming(false)
          onRun()
        }}
      />
    </li>
  )
}

function CardHeader({
  id,
  title,
  model,
  prompt,
}: {
  id: string
  title: string
  model?: string | null
  prompt?: string | null
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h2 id={id} className="text-base font-semibold">
        {title}
      </h2>
      {model ? <AiDraftBadge model={model} prompt={prompt} /> : null}
    </div>
  )
}

function FocusForm({
  label,
  action,
  disabled,
  pending,
  onSubmit,
}: {
  label: string
  action: string
  disabled: boolean
  pending: boolean
  onSubmit: (focus: string) => void
}) {
  const [focus, setFocus] = React.useState("")
  return (
    <form
      className="flex flex-wrap items-center gap-2"
      onSubmit={(e) => {
        e.preventDefault()
        onSubmit(focus.trim())
      }}
    >
      <Input
        aria-label={label}
        placeholder="Focus (optional), e.g. who runs the domain"
        maxLength={500}
        value={focus}
        onChange={(e) => setFocus(e.target.value)}
        className="min-w-0 flex-1 basis-56"
        disabled={disabled}
      />
      <Button
        type="submit"
        variant="outline"
        size="sm"
        disabled={disabled || pending}
      >
        {pending ? <Spinner /> : <SparklesIcon />}
        {pending ? "Working…" : action}
      </Button>
    </form>
  )
}

function AiOffHint() {
  return (
    <p className="text-[13px] text-muted-foreground">
      AI is off for this case. Change its LLM policy to use it.
    </p>
  )
}

function Points({
  caseId,
  points,
}: {
  caseId: string
  points: SummaryPoint[]
}) {
  return (
    <ul className="flex flex-col gap-2">
      {points.map((p, i) => (
        <li key={i} className="flex flex-col gap-1">
          <span className="max-w-[68ch]">{p.text}</span>
          {p.citations.length ? (
            <Citations caseId={caseId} citations={p.citations} />
          ) : null}
        </li>
      ))}
    </ul>
  )
}

/** AI-002: what each point stands on: a statement (opens its entity in the graph) or a note. */
function Citations({
  caseId,
  citations,
}: {
  caseId: string
  citations: CaseCitation[]
}) {
  const chip =
    "inline-flex max-w-full items-center rounded-md border px-1.5 py-0.5 text-[12px] text-muted-foreground hover:bg-accent"
  return (
    <ul className="flex flex-wrap gap-1.5" aria-label="Cited facts">
      {citations.map((c) => {
        const detail = [
          c.text,
          c.source ? `source: ${c.source}` : null,
          c.evidence_sha256 ? `evidence ${shortHash(c.evidence_sha256)}` : null,
          c.quote ? `“${c.quote}”` : null,
        ]
          .filter(Boolean)
          .join(" · ")
        return (
          <li key={c.ref} className="min-w-0">
            {c.note_id ? (
              <Link
                to="/cases/$caseId/notes"
                params={{ caseId }}
                className={chip}
                title={detail}
              >
                <span className="truncate">Note: {c.text}</span>
              </Link>
            ) : c.entity_id ? (
              <Link
                to="/cases/$caseId/graph"
                params={{ caseId }}
                search={{ root: c.entity_id }}
                className={chip}
                title={detail}
              >
                <span className="truncate">{c.text}</span>
              </Link>
            ) : (
              <span className={chip} title={detail}>
                {c.text}
              </span>
            )}
          </li>
        )
      })}
    </ul>
  )
}
