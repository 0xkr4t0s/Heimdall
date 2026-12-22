import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { createJob } from "@/api/gen/sdk.gen"
import type { ExploreSet } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Progress } from "@/components/ui/progress"
import { Spinner } from "@/components/ui/spinner"
import { cn } from "@/lib/utils"
import { entities } from "./model"
import { errorText, readPivots, TooMany } from "./queries"
import {
  MAX_RUN_ENTITIES,
  planTools,
  RUNS_PER_JOB,
  type PlannedJob,
  type RunCase,
  type ToolPlan,
} from "./run-plan"

type Started = { jobId: string; caseId: string; runs: number }

const runsText = (n: number) =>
  `${n.toLocaleString("en")} ${n === 1 ? "run" : "runs"}`
const jobsText = (n: number) => `${n} ${n === 1 ? "job" : "jobs"}`
const sum = (jobs: { runs: number }[]) =>
  jobs.reduce((total, j) => total + j.runs, 0)

// GRAPH-011, GRAPH-007: runs one tool on a whole set. It says how many runs in how many jobs before
// anything starts, and which entities are left out and why.
export function RunDialog({
  set,
  total,
  onClose,
  onJobStarted,
}: {
  set: ExploreSet
  total: number
  onClose: () => void
  onJobStarted: (jobId: string) => void
}) {
  const queryClient = useQueryClient()
  const [progress, setProgress] = React.useState({ done: 0, total })
  const tooMany = total > MAX_RUN_ENTITIES
  const read = useQuery({
    queryKey: [{ _id: "explorePivots", set }],
    queryFn: ({ signal }) =>
      readPivots(queryClient, set, signal, (done, all) =>
        setProgress({ done, total: all })
      ),
    enabled: !tooMany,
    retry: false,
    // Read once for this dialog: the plan must not change under the button.
    staleTime: Infinity,
    gcTime: 0,
  })
  const plans = React.useMemo(
    () => (read.data ? planTools(read.data.found, read.data.cases) : []),
    [read.data]
  )
  const [filter, setFilter] = React.useState("")
  const [key, setKey] = React.useState<string | null>(null)
  const [started, setStarted] = React.useState<Started[]>([])
  // Jobs of the chosen tool that are still to start; null until it is started.
  const [left, setLeft] = React.useState<PlannedJob[] | null>(null)
  const [starting, setStarting] = React.useState(false)
  const [error, setError] = React.useState<string | null>(null)

  const plan = plans.find((p) => p.key === key)
  const cases = read.data?.cases ?? []
  const words = filter.toLowerCase().split(/\s+/).filter(Boolean)
  const shown = plans.filter((p) =>
    words.every((w) => `${p.title} ${p.on}`.toLowerCase().includes(w))
  )
  const finished = left?.length === 0

  const start = async (jobs: PlannedJob[]) => {
    setStarting(true)
    setError(null)
    let rest = jobs
    setLeft(rest)
    try {
      // One after the other, so that after a failure it is known what started.
      for (const job of jobs) {
        const { data } = await createJob({
          path: { case_id: job.caseId },
          body: job.body,
          throwOnError: true,
        })
        rest = rest.slice(1)
        setLeft(rest)
        setStarted((all) => [
          ...all,
          { jobId: data.job_id, caseId: job.caseId, runs: job.runs },
        ])
        onJobStarted(data.job_id)
      }
    } catch (e) {
      setError(errorText(e))
    } finally {
      setStarting(false)
      void queryClient.invalidateQueries({
        predicate: (q) =>
          (q.queryKey[0] as { _id?: string } | undefined)?._id === "listJobs",
      })
    }
  }

  const tooManyNow = read.error instanceof TooMany ? read.error.total : null
  return (
    <Dialog
      open
      onOpenChange={(next) => {
        // Halfway through, closing would hide what started and what didn't.
        if (!next && !starting) onClose()
      }}
    >
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>Run a tool on {entities(total)}</DialogTitle>
          <DialogDescription>
            One run for each different value. A job holds up to {RUNS_PER_JOB}{" "}
            runs and belongs to one case.
          </DialogDescription>
        </DialogHeader>
        {tooMany || tooManyNow !== null ? (
          <p>
            A tool runs on at most {entities(MAX_RUN_ENTITIES)} at once, and
            this is {(tooManyNow ?? total).toLocaleString("en")}. Add a filter
            or choose rows first.
          </p>
        ) : read.isPending ? (
          <div className="flex flex-col gap-2">
            <Progress
              aria-label="Reading what can run"
              value={
                progress.total ? (progress.done / progress.total) * 100 : 0
              }
            />
            <p className="text-sm text-muted-foreground" role="status">
              Reading what can run on {progress.done.toLocaleString("en")} of{" "}
              {entities(progress.total)}…
            </p>
          </div>
        ) : read.isError ? (
          <p className="text-destructive">{errorText(read.error)}</p>
        ) : plans.length === 0 ? (
          <p className="text-muted-foreground">
            No tool takes any of these as input.
          </p>
        ) : left === null ? (
          <>
            {plans.length > 6 ? (
              <Input
                type="search"
                aria-label="Find a tool"
                placeholder="Find a tool"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
              />
            ) : null}
            <fieldset className="flex max-h-[40vh] flex-col divide-y overflow-y-auto rounded-lg border">
              <legend className="sr-only">Tool</legend>
              {shown.map((p) => (
                <ToolRow
                  key={p.key}
                  plan={p}
                  chosen={p.key === key}
                  onChoose={() => setKey(p.key)}
                />
              ))}
              {shown.length === 0 ? (
                <p className="px-3 py-2 text-muted-foreground">
                  No tool matches.
                </p>
              ) : null}
            </fieldset>
            {plan ? <PlanText plan={plan} cases={cases} /> : null}
          </>
        ) : (
          <StartedJobs started={started} cases={cases} />
        )}
        {error ? (
          <p role="alert" className="text-destructive">
            {error}
            {left?.length
              ? ` ${jobsText(left.length)} with ${runsText(sum(left))} did not start.`
              : ""}
          </p>
        ) : null}
        <DialogFooter>
          {finished ? (
            <Button onClick={onClose}>Done</Button>
          ) : left ? (
            <Button disabled={starting} onClick={() => void start(left)}>
              {starting ? <Spinner /> : null}
              {starting
                ? "Starting…"
                : `Start the other ${runsText(sum(left))}`}
            </Button>
          ) : (
            <Button
              disabled={!plan?.runs}
              onClick={() => plan && void start(plan.jobs)}
            >
              {plan?.runs ? `Start ${runsText(plan.runs)}` : "Start"}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function ToolRow({
  plan,
  chosen,
  onChoose,
}: {
  plan: ToolPlan
  chosen: boolean
  onChoose: () => void
}) {
  const off = plan.runs === 0
  return (
    <label
      className={cn(
        "flex items-start gap-3 px-3 py-2",
        off ? "text-muted-foreground" : "cursor-pointer hover:bg-muted/50",
        chosen && "bg-selection"
      )}
    >
      <input
        type="radio"
        name="tool"
        className="mt-1 accent-primary"
        checked={chosen}
        disabled={off}
        onChange={onChoose}
      />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="font-medium">{plan.title}</span>
        <span className="text-sm text-muted-foreground">
          {off ? `Off: ${plan.leftOut[0]?.why}` : `On ${plan.on}`}
        </span>
      </span>
      {off ? null : (
        <span className="shrink-0 text-sm tabular-nums">
          {runsText(plan.runs)}
        </span>
      )}
    </label>
  )
}

function PlanText({ plan, cases }: { plan: ToolPlan; cases: RunCase[] }) {
  const title = (id: string) => cases.find((c) => c.id === id)?.title ?? id
  const byCase = [...new Set(plan.jobs.map((j) => j.caseId))].map((id) => ({
    id,
    jobs: plan.jobs.filter((j) => j.caseId === id),
  }))
  return (
    <div className="flex flex-col gap-1.5" role="status">
      <p>
        Starts {runsText(plan.runs)} in {jobsText(plan.jobs.length)}, for{" "}
        {entities(plan.entities)}
        {plan.noisy ? ". The other side may notice these" : ""}.
      </p>
      {byCase.length > 1 ? (
        <ul className="text-sm text-text-secondary">
          {byCase.map(({ id, jobs }) => (
            <li key={id}>
              {title(id)}: {runsText(sum(jobs))} in {jobsText(jobs.length)}
            </li>
          ))}
        </ul>
      ) : null}
      {plan.leftOut.map((l) => (
        <p key={l.caseId} className="text-sm text-muted-foreground">
          Left out in {title(l.caseId)}: {runsText(l.runs)}, {l.why}.
        </p>
      ))}
    </div>
  )
}

function StartedJobs({
  started,
  cases,
}: {
  started: Started[]
  cases: RunCase[]
}) {
  return (
    <div className="flex flex-col gap-2" role="status">
      <p>
        Started {runsText(sum(started))} in {jobsText(started.length)}. The
        table fills in as they finish.
      </p>
      <ul className="max-h-[40vh] overflow-y-auto">
        {started.map((s) => (
          <li key={s.jobId}>
            <Link
              to="/cases/$caseId/jobs/$jobId"
              params={{ caseId: s.caseId, jobId: s.jobId }}
              className="text-accent-foreground hover:underline"
            >
              {cases.find((c) => c.id === s.caseId)?.title ?? "Job"}:{" "}
              {runsText(s.runs)}
            </Link>
          </li>
        ))}
      </ul>
    </div>
  )
}
