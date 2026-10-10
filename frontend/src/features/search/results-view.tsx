import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { ExternalLinkIcon, ImageIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  cancelJobMutation,
  createJobMutation,
  getJobQueryKey,
  listAdaptersOptions,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { JobOut, RunOut } from "@/api/gen/types.gen"
import { Segmented } from "@/components/segmented"
import { StatusBadge, type Status } from "@/components/status-badge"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { TERMINAL_JOB, type LiveRun } from "@/features/jobs/job-events"
import { useJobEvents } from "@/features/jobs/use-job-events"
import { useDensity } from "@/hooks/use-density"
import { cn } from "@/lib/utils"
import {
  CAPTURE,
  MATCH_LABEL,
  domainOf,
  evidenceUrl,
  frameLabel,
  frameOfRun,
  hitsOf,
  searchedEngines,
  searchedFrames,
  type HitRow,
} from "./model"
import { useFrames } from "./use-frames"
import { useJobResults } from "./use-job-results"

/**
 * MV-001/006: one search job, every frame by every engine. Each engine's run shows its own state,
 * and its results appear as soon as it has them. Each result can be captured (MV-009).
 */
export function ResultsView({ job }: { job: JobOut }) {
  const caseId = job.case_id
  const queryClient = useQueryClient()
  const active = !TERMINAL_JOB.has(job.status)
  const live = useJobEvents(job.id, caseId, active)
  const results = useJobResults(job.id, live)
  const adapters = useQuery(listAdaptersOptions())
  const titleOf = (name: string) =>
    adapters.data?.find((a) => a.name === name)?.title ?? name
  const capture = adapters.data?.find((a) => a.name === CAPTURE && a.enabled)

  const frames = useFrames(caseId, searchedFrames(job))
  const engines = searchedEngines(job)
  const hits = hitsOf(results.data ?? [], job.runs)
  const [engine, setEngine] = React.useState<string>("all")
  const [frame, setFrame] = React.useState<string | null>(null)
  const [density, setDensity] = useDensity("reverse-search")
  const status = (live.status ?? job.status) as Status

  const shown = hits
    .filter((h) => engine === "all" || h.adapter === engine)
    .filter((h) => frame === null || h.frame_sha256 === frame)
    .sort((a, b) => a.rank - b.rank || a.adapter.localeCompare(b.adapter))

  const cancel = useMutation({
    ...cancelJobMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({
        queryKey: getJobQueryKey({ path: { job_id: job.id } }),
      })
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })

  return (
    <div className="flex flex-col gap-5" data-density={density}>
      <section
        aria-label="Engines and frames"
        className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
      >
        <div className="flex flex-wrap items-center gap-3">
          <h2 className="text-base font-semibold">
            {frames.length === 1 ? "1 frame" : `${frames.length} frames`} on{" "}
            {engines.length === 1 ? "1 engine" : `${engines.length} engines`}
          </h2>
          <StatusBadge status={status} />
          <div className="flex-1" />
          {!TERMINAL_JOB.has(status) ? (
            <Button
              variant="outline"
              size="sm"
              disabled={cancel.isPending}
              onClick={() => cancel.mutate({ path: { job_id: job.id } })}
            >
              Cancel search
            </Button>
          ) : null}
        </div>
        <div className="overflow-x-auto">
          <table className="w-full min-w-[520px] text-left text-sm">
            <thead className="text-[13px] text-muted-foreground">
              <tr>
                <th className="py-2 pr-3 font-normal">Frame</th>
                {engines.map((name) => (
                  <th key={name} className="px-3 py-2 font-normal">
                    {titleOf(name)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {frames.map((f) => {
                const on = frame === f.sha256
                const label = frameLabel(f, frames)
                return (
                  <tr key={f.sha256} className="border-t">
                    <th scope="row" className="py-2 pr-3 font-normal">
                      <button
                        type="button"
                        aria-pressed={on}
                        title={on ? "Show every frame" : "Show only this frame"}
                        onClick={() => setFrame(on ? null : f.sha256)}
                        className={cn(
                          "flex items-center gap-2.5 rounded-md p-1 text-left",
                          on && "bg-selection ring-2 ring-primary"
                        )}
                      >
                        <img
                          src={evidenceUrl(f.sha256, caseId)}
                          alt=""
                          className="h-10 w-16 rounded bg-media object-contain"
                        />
                        <span className="font-mono text-xs">{label}</span>
                      </button>
                    </th>
                    {engines.map((name) => {
                      const run = job.runs.find(
                        (r) => r.adapter === name && frameOfRun(r) === f.sha256
                      )
                      return (
                        <td key={name} className="px-3 py-2 align-middle">
                          {run ? (
                            <RunCell
                              run={run}
                              live={live.runs[run.id]}
                              hits={
                                hits.filter((h) => h.runId === run.id).length
                              }
                              caseId={caseId}
                              jobId={job.id}
                            />
                          ) : null}
                        </td>
                      )
                    })}
                  </tr>
                )
              })}
            </tbody>
          </table>
        </div>
      </section>

      <section aria-label="Results" className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center gap-3">
          <h2 className="text-base font-semibold">Results</h2>
          <Segmented
            label="Engine"
            value={engine}
            onChange={setEngine}
            options={[
              { value: "all", label: "All engines", count: hits.length },
              ...engines.map((name) => ({
                value: name,
                label: titleOf(name),
                count: hits.filter((h) => h.adapter === name).length,
              })),
            ]}
          />
          <div className="flex-1" />
          <Segmented
            label="Density"
            value={density}
            onChange={setDensity}
            options={[
              { value: "comfortable", label: "Comfortable" },
              { value: "console", label: "Console" },
            ]}
          />
        </div>
        {results.isPending ? (
          <Skeleton className="h-40 w-full" />
        ) : shown.length === 0 ? (
          <p className="rounded-xl border bg-card px-5 py-6 text-muted-foreground">
            {TERMINAL_JOB.has(status)
              ? "No engine found this image."
              : "Results appear here as each engine finishes."}
          </p>
        ) : (
          <div className="overflow-x-auto rounded-xl border bg-card">
            <table className="w-full min-w-[720px] text-left">
              <thead className="border-b text-[13px] text-muted-foreground">
                <tr>
                  <th className="px-5 py-2.5 font-normal">Page</th>
                  <th className="px-3 py-2.5 font-normal">Engine</th>
                  <th className="px-3 py-2.5 font-normal">Frame</th>
                  <th className="px-3 py-2.5 text-right font-normal">Rank</th>
                  <th className="px-3 py-2.5 font-normal">
                    <span className="sr-only">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {shown.map((hit) => (
                  <HitRowView
                    key={hit.id}
                    hit={hit}
                    dense={density === "console"}
                    engine={
                      density === "console" ? hit.adapter : titleOf(hit.adapter)
                    }
                    frame={frameLabel(
                      frames.find((f) => f.sha256 === hit.frame_sha256) ?? {
                        sha256: hit.frame_sha256,
                      },
                      frames
                    )}
                    caseId={caseId}
                    canCapture={Boolean(capture)}
                  />
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  )
}

function RunCell({
  run,
  live,
  hits,
  caseId,
  jobId,
}: {
  run: RunOut
  live?: LiveRun
  hits: number
  caseId: string
  jobId: string
}) {
  const status = (live?.status ?? run.status) as Status
  const errorClass = live?.errorClass ?? run.error_class
  const errorText = live?.errorMessage ?? run.error_message
  return (
    <div className="flex flex-col items-start gap-1">
      <div className="flex items-center gap-2">
        <StatusBadge status={status} />
        {status === "succeeded" || hits > 0 ? (
          <span className="text-[13px] text-muted-foreground tabular-nums">
            {hits === 1 ? "1 result" : `${hits} results`}
          </span>
        ) : null}
      </div>
      {status === "needs_human" && run.queue === "browser" ? (
        <Link
          to="/cases/$caseId/jobs/$jobId/handoff/$runId"
          params={{ caseId, jobId, runId: run.id }}
          className={buttonVariants({ variant: "warning", size: "xs" })}
        >
          Open live browser
        </Link>
      ) : null}
      {status === "failed" && errorClass ? (
        <span className="text-[13px]" title={errorText ?? undefined}>
          <span className="font-semibold text-destructive">{errorClass}</span>
          {errorText ? (
            <span className="line-clamp-2 text-text-secondary">
              {errorText}
            </span>
          ) : null}
        </span>
      ) : null}
      {status === "running" && live?.message ? (
        <span className="line-clamp-1 text-[13px] text-muted-foreground">
          {live.message}
        </span>
      ) : null}
    </div>
  )
}

function HitRowView({
  hit,
  dense,
  engine,
  frame,
  caseId,
  canCapture,
}: {
  hit: HitRow
  dense: boolean
  engine: string
  frame: string
  caseId: string
  canCapture: boolean
}) {
  const queryClient = useQueryClient()
  const capture = useMutation({
    ...createJobMutation(),
    onSuccess: () => {
      toast.success("Capturing the page", {
        description: domainOf(hit.page_url),
      })
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const title = hit.page_title || hit.site_name || domainOf(hit.page_url)
  const cell = dense ? "py-1.5" : "py-3"

  return (
    <tr className="border-b last:border-b-0">
      <td className={cn("px-5", cell)}>
        <div className="flex items-center gap-3">
          {dense ? null : (
            // Third-party thumbnails are never hot-linked (06 §3); the proxy arrives with fusion (M1.9).
            <span
              aria-hidden="true"
              className="flex h-10 w-14 shrink-0 items-center justify-center rounded bg-secondary text-muted-foreground"
            >
              <ImageIcon className="size-4" />
            </span>
          )}
          <div className="flex min-w-0 flex-col">
            <a
              href={hit.page_url}
              target="_blank"
              rel="noreferrer noopener"
              className="flex items-center gap-1 font-medium text-accent-foreground hover:underline"
            >
              <span className="truncate">{title}</span>
              <ExternalLinkIcon
                className="size-3.5 shrink-0"
                aria-hidden="true"
              />
            </a>
            <span className="truncate text-[13px] text-muted-foreground">
              {domainOf(hit.page_url)}
              {hit.match_type !== "unknown"
                ? ` · ${MATCH_LABEL[hit.match_type]}`
                : ""}
              {hit.width && hit.height ? ` · ${hit.width}×${hit.height}` : ""}
            </span>
          </div>
        </div>
      </td>
      <td
        className={cn(
          "px-3 text-text-secondary",
          cell,
          dense && "font-mono text-xs"
        )}
      >
        {engine}
      </td>
      <td className={cn("px-3 font-mono text-xs text-text-secondary", cell)}>
        {frame}
      </td>
      <td className={cn("px-3 text-right tabular-nums", cell)}>{hit.rank}</td>
      <td className={cn("px-3 text-right", cell)}>
        {canCapture ? (
          <Button
            variant="outline"
            size="sm"
            disabled={capture.isPending || capture.isSuccess}
            onClick={() =>
              capture.mutate({
                path: { case_id: caseId },
                body: {
                  adapters: [CAPTURE],
                  input: { url: hit.page_url },
                  recipe: "page_capture",
                },
              })
            }
          >
            {capture.isSuccess ? "Capturing" : "Capture page"}
          </Button>
        ) : null}
      </td>
    </tr>
  )
}
