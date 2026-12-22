import * as React from "react"
import {
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { jobsInfiniteOptions } from "@/api/infinite"
import {
  cancelJobMutation,
  createJobMutation,
  jobResultsOptions,
  listJobsQueryKey,
  resumeRunMutation,
  startNearbyJobMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CreateJobData,
  JobOut,
  NearbyJobIn,
  RunOut,
} from "@/api/gen/types.gen"
import { StatusBadge, type Status } from "@/components/status-badge"
import { Time } from "@/components/time"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { readUntilResumed } from "@/features/inbox/resumed"
import { isOverheadJob } from "@/features/map/overhead"
import { searchOfJob } from "@/features/nearby/model"
import {
  RECIPE_TITLE,
  recipeRun,
  recipeSubject,
  shownStatus,
  waitsForChoice,
} from "@/features/recipes/model"
import { RecipeSteps } from "@/features/recipes/recipe-steps"
import { useStartRecipe } from "@/features/recipes/use-start-recipe"
import { StartedByRule } from "@/features/rules/started-by"
import { satelliteJob } from "@/features/satellite/model"
import { isKeyframesJob, isSearchJob } from "@/features/search/model"
import { TERMINAL_JOB, type LiveRun } from "./job-events"
import { ResultView } from "./result-view"
import { useJobEvents } from "./use-job-events"

// UI-002: live progress per adapter run, partial results as they arrive, and errors.
export function JobsPage({ caseId }: { caseId: string }) {
  const jobs = useInfiniteQuery(jobsInfiniteOptions(caseId))
  const items = jobs.data?.pages.flatMap((p) => p.items) ?? []

  if (jobs.isPending) return <Skeleton className="h-40 w-full" />
  if (jobs.isError)
    return <p className="text-destructive">{errorMessage(jobs.error)}</p>
  if (items.length === 0) {
    return (
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>No jobs yet</EmptyTitle>
          <EmptyDescription>
            Start a job with New job. Progress streams in live.
          </EmptyDescription>
        </EmptyHeader>
      </Empty>
    )
  }
  return (
    <div className="flex max-w-[1200px] flex-col gap-3.5">
      {items.map((job, i) => (
        <JobCard
          key={job.id}
          job={job}
          caseId={caseId}
          defaultOpen={i === 0 || !TERMINAL_JOB.has(job.status)}
        />
      ))}
      {jobs.hasNextPage ? (
        <Button
          variant="outline"
          className="self-start"
          onClick={() => void jobs.fetchNextPage()}
        >
          Show older jobs
        </Button>
      ) : null}
    </div>
  )
}

/** What a job is called: its recipe where that has a name, else its tools by title. */
export function jobTitle(
  job: JobOut,
  sourceTitle: (source: string) => string
): string {
  if (job.recipe && recipeRun(job)) {
    const subject = recipeSubject(job)
    const name = RECIPE_TITLE[job.recipe] ?? job.recipe
    return subject ? `${name}: ${subject}` : name
  }
  if (job.recipe && RECIPE_TITLE[job.recipe]) {
    const step = isKeyframesJob(job)
      ? ": keyframes"
      : isSearchJob(job)
        ? ": search"
        : ""
    return `${RECIPE_TITLE[job.recipe]}${step}`
  }
  if (job.recipe === "monitor")
    return `Monitor check: ${job.runs.map((r) => sourceTitle(r.adapter)).join(", ")}`
  const message =
    typeof job.input.message === "string" ? `: ${job.input.message}` : ""
  const tools = [...new Set(job.runs.map((r) => sourceTitle(r.adapter)))]
  return `${tools.join(", ") || "Job"}${message}`
}

/** Started from the Report tab only (CORE-011, AI-003), so it can't be retried here. */
const isExportJob = (job: JobOut) =>
  job.runs.some(
    (r) => r.adapter === "case_export" || r.adapter === "report_narrative"
  )

const RETRYABLE = new Set(["failed", "partial", "cancelled"])

// Retry re-runs only the adapters that did not succeed, with the same input. A job with `each`
// (frames by engines) re-runs the failed adapters on the items whose runs failed.
export function retryBody(job: JobOut): CreateJobData["body"] {
  const failed = job.runs.filter((r) => RETRYABLE.has(r.status))
  const runs = failed.length > 0 ? failed : job.runs
  const adapters = [...new Set(runs.map((r) => r.adapter))]
  const { each, ...input } = job.input
  if (!Array.isArray(each) || each.length === 0)
    return { adapters, input: job.input, recipe: job.recipe }
  const keys = Object.keys(each[0] as Record<string, unknown>)
  const items = new Map<string, Record<string, unknown>>()
  for (const run of runs) {
    const item = Object.fromEntries(keys.map((k) => [k, run.input[k]]))
    items.set(JSON.stringify(item), item)
  }
  return { adapters, input, each: [...items.values()], recipe: job.recipe }
}

/**
 * A "What else was here" job (GEO-030) asked each source something else, so the server works that out
 * again from the question, for the sources that did not succeed.
 */
export function nearbyBody(job: JobOut): NearbyJobIn {
  const question = job.input.question as NearbyJobIn
  return { ...question, sources: retryBody(job).adapters }
}

/** What a job's own page has beyond its card, in the words of the button; null for nothing. */
function opensAs(job: JobOut): string | null {
  if (recipeRun(job))
    return waitsForChoice(job)
      ? "Pick frames"
      : isSearchJob(job)
        ? "Open results"
        : null
  if (isKeyframesJob(job)) return "Pick frames"
  return isSearchJob(job) || isOverheadJob(job) || satelliteJob(job)
    ? "Open results"
    : null
}

export function JobCard({
  job,
  caseId,
  defaultOpen,
}: {
  job: JobOut
  caseId: string
  defaultOpen: boolean
}) {
  const queryClient = useQueryClient()
  const title = jobTitle(job, useSourceTitle())
  const [open, setOpen] = React.useState(defaultOpen)
  const [showResults, setShowResults] = React.useState(false)
  const active = !TERMINAL_JOB.has(job.status)
  const live = useJobEvents(job.id, caseId, open || active)
  const status = shownStatus(job, live.status ?? job.status)
  const recipe = recipeRun(job)
  const opens = opensAs(job)
  const nearbyPage = searchOfJob(job)
  const cancel = useMutation({
    ...cancelJobMutation(),
    onSuccess: () =>
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      }),
    onError: (e) => toast.error(errorMessage(e)),
  })
  const restarted = {
    onSuccess: () => {
      toast.success("Started the job again")
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
    },
    onError: (e: unknown) => toast.error(errorMessage(e)),
  }
  const retry = useMutation({ ...createJobMutation(), ...restarted })
  const nearby = useMutation({ ...startNearbyJobMutation(), ...restarted })
  // A recipe starts over as a whole: its later steps follow from what the first ones find.
  const again = useStartRecipe()
  const runAgain = () => {
    const path = { case_id: caseId }
    if (job.recipe === "nearby") {
      nearby.mutate({ path, body: nearbyBody(job) })
      return
    }
    if (!recipe || !job.recipe) {
      retry.mutate({ path, body: retryBody(job) })
      return
    }
    again.mutate(
      { path, body: { recipe: job.recipe, input: job.input } },
      {
        onSuccess: () => toast.success("Started the recipe again"),
        onError: (e) => toast.error(errorMessage(e)),
      }
    )
  }
  const results = useQuery({
    ...jobResultsOptions({ path: { job_id: job.id } }),
    enabled: showResults,
  })

  return (
    <section
      aria-label={title}
      className={`flex flex-col gap-3.5 rounded-xl border bg-card px-5 py-4 ${status === "needs_human" ? "border-warning-border" : ""}`}
    >
      <div className="flex flex-wrap items-center gap-3">
        <StatusBadge status={status} />
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
          className="flex min-w-0 flex-1 basis-80 flex-col text-left"
        >
          <span className="truncate text-base font-semibold">{title}</span>
          <span className="text-sm text-muted-foreground">
            Job {job.id.slice(-6)} · started <Time value={job.created_at} />
          </span>
        </button>
        <div className="flex flex-wrap gap-2">
          {active ? (
            <Button
              variant="outline"
              size="sm"
              disabled={cancel.isPending}
              onClick={() => cancel.mutate({ path: { job_id: job.id } })}
            >
              Cancel
            </Button>
          ) : null}
          {RETRYABLE.has(status) && !isExportJob(job) ? (
            <Button
              variant="outline"
              size="sm"
              disabled={retry.isPending || nearby.isPending || again.isPending}
              onClick={runAgain}
            >
              Run again
            </Button>
          ) : null}
          {opens ? (
            <Link
              to="/cases/$caseId/jobs/$jobId"
              params={{ caseId, jobId: job.id }}
              className={buttonVariants({
                variant: waitsForChoice(job) ? "warning" : "outline",
                size: "sm",
              })}
            >
              {opens}
            </Link>
          ) : null}
          {nearbyPage ? (
            <Link
              to="/cases/$caseId/map/nearby"
              params={{ caseId }}
              search={nearbyPage}
              className={buttonVariants({ variant: "outline", size: "sm" })}
            >
              Open results
            </Link>
          ) : null}
          <Button
            variant="ghost"
            size="sm"
            onClick={() => setShowResults((s) => !s)}
          >
            {showResults ? "Hide results" : "Show results"}
          </Button>
        </div>
      </div>
      {recipe || job.investigation_id ? (
        <StartedByRule jobId={job.id} investigationId={job.investigation_id} />
      ) : null}
      {open ? (
        <div className="flex flex-col gap-3 border-t pt-3.5">
          {recipe ? <RecipeSteps run={recipe} caseId={caseId} /> : null}
          {job.runs.map((run) => (
            <RunRow
              key={run.id}
              run={run}
              live={live.runs[run.id]}
              caseId={caseId}
              jobId={job.id}
            />
          ))}
        </div>
      ) : null}
      {showResults ? (
        <div className="border-t pt-3.5">
          {results.isPending ? (
            <Skeleton className="h-16 w-full" />
          ) : (results.data ?? []).length === 0 ? (
            <p className="text-base text-muted-foreground">No results yet.</p>
          ) : (
            <ol className="flex max-h-80 flex-col gap-1.5 overflow-y-auto font-mono text-xs">
              {results.data?.map((r) => (
                <li
                  key={r.id}
                  className="rounded-md bg-muted px-2.5 py-1.5 break-all"
                >
                  <ResultView result={r} caseId={caseId} />
                </li>
              ))}
            </ol>
          )}
        </div>
      ) : null}
    </section>
  )
}

function RunRow({
  run,
  live,
  caseId,
  jobId,
}: {
  run: RunOut
  live?: LiveRun
  caseId: string
  jobId: string
}) {
  const queryClient = useQueryClient()
  const tool = useSourceTitle()(run.adapter)
  const status = (live?.status ?? run.status) as Status
  const errorClass = live?.errorClass ?? run.error_class
  const errorText = live?.errorMessage ?? run.error_message
  const resume = useMutation({
    ...resumeRunMutation(),
    onSuccess: () => {
      toast.success("Resuming the run")
      void readUntilResumed(queryClient, run.id)
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-3">
        <span className="min-w-40 font-medium">{tool}</span>
        <StatusBadge status={status} />
        {live?.message && status === "running" ? (
          <span className="truncate text-sm text-muted-foreground">
            {live.message}
          </span>
        ) : null}
        <span className="ml-auto text-sm text-muted-foreground">
          {live ? `${live.results} results, ${live.evidence} evidence` : null}
          {run.attempts > 1 ? ` · attempt ${run.attempts}` : null}
          {run.egress_route ? ` · route ${run.egress_route}` : null}
        </span>
      </div>
      {status === "running" ? (
        <Progress value={live?.pct ?? 0} aria-label={`${tool} progress`} />
      ) : null}
      {status === "needs_human" ? (
        <div className="flex flex-wrap items-center gap-3 rounded-lg border border-warning-border bg-warning-muted px-3.5 py-2.5">
          <span className="flex-1 text-base text-warning">
            {live?.needsHuman || "This run is waiting for you."}
          </span>
          {run.queue === "browser" ? (
            <Link
              to="/cases/$caseId/jobs/$jobId/handoff/$runId"
              params={{ caseId, jobId, runId: run.id }}
              className={buttonVariants({ variant: "warning", size: "sm" })}
            >
              Open live browser
            </Link>
          ) : null}
          <Button
            variant={run.queue === "browser" ? "outline" : "warning"}
            size="sm"
            disabled={resume.isPending}
            onClick={() => resume.mutate({ path: { run_id: run.id } })}
          >
            Resume
          </Button>
        </div>
      ) : null}
      {status === "failed" && errorClass ? (
        <p className="text-base">
          <span className="font-semibold text-destructive">{errorClass}</span>
          {errorText ? (
            <span className="text-text-secondary">: {errorText}</span>
          ) : null}
        </p>
      ) : null}
      {status === "failed" ? (
        <Link
          to="/code"
          search={{ job: jobId, run: run.id }}
          className={`self-start ${buttonVariants({ variant: "outline", size: "sm" })}`}
        >
          Fix this tool
        </Link>
      ) : null}
    </div>
  )
}
