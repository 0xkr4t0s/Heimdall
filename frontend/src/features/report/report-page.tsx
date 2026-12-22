import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { ApiError, errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  listExportsOptions,
  listExportsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { ExportOut, ExportResult } from "@/api/gen/types.gen"
import { StatusBadge, type Status } from "@/components/status-badge"
import { Time } from "@/components/time"
import { buttonVariants } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { useJobEvents } from "@/features/jobs/use-job-events"
import { formatBytes } from "@/lib/format"
import { cn } from "@/lib/utils"
import { ExportForm } from "./export-form"

// CORE-011 (W1.1): a report of the case and a ZIP of its evidence, made as a job.
export function ReportPage({ caseId }: { caseId: string }) {
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const exports = useQuery(listExportsOptions({ path: { case_id: caseId } }))

  if (exports.isPending || kase.isPending)
    return <Skeleton className="h-64 w-full" />
  if (exports.isError) {
    // The case itself loaded, so a 404 means that the server has no such route.
    const missing =
      exports.error instanceof ApiError && exports.error.status === 404
    return missing ? (
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>This server can't make reports yet</EmptyTitle>
          <EmptyDescription>
            Reports come with the Rust server, and this one still runs the
            Python server.
          </EmptyDescription>
        </EmptyHeader>
      </Empty>
    ) : (
      <p className="text-destructive">{errorMessage(exports.error)}</p>
    )
  }
  const archived = kase.data?.status === "archived"

  return (
    <div className="flex max-w-[900px] flex-col gap-5">
      <p className="max-w-2xl text-muted-foreground">
        A report is one web page that opens anywhere and prints to PDF. The ZIP
        with it holds the evidence files and a list of their hashes, so that
        others can check that nothing was changed.
      </p>
      {archived ? (
        <p className="text-muted-foreground">
          This case is archived. Reopen it to make a new report.
        </p>
      ) : (
        <ExportForm caseId={caseId} caseTitle={kase.data?.title ?? ""} />
      )}
      <h2 className="mt-2 text-base font-semibold">Reports made</h2>
      {exports.data.length === 0 ? (
        <p className="text-muted-foreground">None yet.</p>
      ) : (
        <ul aria-label="Reports made" className="flex flex-col gap-3">
          {exports.data.map((item) => (
            <ExportRow key={item.job_id} caseId={caseId} item={item} />
          ))}
        </ul>
      )}
    </div>
  )
}

function ExportRow({ caseId, item }: { caseId: string; item: ExportOut }) {
  const active = !TERMINAL_JOB.has(item.status)
  return (
    <li className="flex flex-col gap-3 rounded-xl border bg-card p-5">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className="min-w-0 font-semibold break-words">{item.title}</span>
        {active || item.status !== "succeeded" ? (
          <StatusBadge status={item.status as Status} />
        ) : null}
        <span className="flex-1" />
        <Time
          value={item.finished_at ?? item.created_at}
          className="text-[13px] text-muted-foreground"
        />
      </div>
      {active ? <Running caseId={caseId} jobId={item.job_id} /> : null}
      {item.error ? (
        <p className="text-sm break-words text-destructive">{item.error}</p>
      ) : null}
      {item.result ? (
        <Files caseId={caseId} item={item} result={item.result} />
      ) : null}
    </li>
  )
}

function Running({ caseId, jobId }: { caseId: string; jobId: string }) {
  const queryClient = useQueryClient()
  const live = useJobEvents(jobId, caseId)
  const run = Object.values(live.runs)[0]
  const ended = live.status !== null && TERMINAL_JOB.has(live.status)
  React.useEffect(() => {
    if (ended)
      void queryClient.invalidateQueries({
        queryKey: listExportsQueryKey({ path: { case_id: caseId } }),
      })
  }, [ended, caseId, queryClient])
  return (
    <div className="flex flex-col gap-2">
      <Progress value={run?.pct ?? 0} aria-label="Progress" />
      <div className="flex flex-wrap justify-between gap-3 text-[13px] text-muted-foreground">
        <span>{run?.message || "Waiting to start"}</span>
        <Link
          to="/cases/$caseId/jobs"
          params={{ caseId }}
          className="hover:text-foreground hover:underline"
        >
          Show in Jobs
        </Link>
      </div>
    </div>
  )
}

const count = (n: number, one: string, many: string) =>
  `${n.toLocaleString("en-GB")} ${n === 1 ? one : many}`

function Files({
  caseId,
  item,
  result,
}: {
  caseId: string
  item: ExportOut
  result: ExportResult
}) {
  const href = (sha256: string) =>
    `/api/evidence/${sha256}/content?case_id=${encodeURIComponent(caseId)}`
  const outline = cn(buttonVariants({ variant: "outline", size: "sm" }))
  const contents = [
    count(result.entities, "entity", "entities"),
    count(result.locations, "confirmed location", "confirmed locations"),
    count(result.evidence, "evidence file", "evidence files"),
    count(result.notes, "note", "notes"),
  ]
  return (
    <>
      <p className="text-sm text-muted-foreground">
        {contents.join(", ")}.{" "}
        {result.left_out > 0
          ? `${count(result.left_out, "file it cites is", "files it cites are")} not in the ZIP; the report says why.`
          : null}
      </p>
      <div className="flex flex-wrap items-center gap-2">
        {item.report_available ? (
          <a href={href(result.report_sha256)} download className={outline}>
            Download report ({formatBytes(result.report_size)})
          </a>
        ) : null}
        {item.zip_available ? (
          <a href={href(result.zip_sha256)} download className={outline}>
            Download ZIP ({formatBytes(result.zip_size)})
          </a>
        ) : null}
        {result.timestamp.state === "stamped" && result.timestamp.sha256 ? (
          <a
            href={href(result.timestamp.sha256)}
            download
            className={outline}
            title="Proves when the ZIP existed. Send it with the ZIP."
          >
            Download time stamp
          </a>
        ) : null}
        {!item.report_available && !item.zip_available ? (
          <span className="text-sm text-muted-foreground">
            Its files were deleted from the evidence.
          </span>
        ) : null}
      </div>
      {result.timestamp.state === "failed" ? (
        <p className="text-sm text-warning">
          The ZIP has no trusted time stamp: {result.timestamp.detail}
        </p>
      ) : null}
    </>
  )
}
