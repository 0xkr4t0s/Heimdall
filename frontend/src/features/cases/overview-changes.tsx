import * as React from "react"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { getInboxOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { InboxOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import {
  count,
  investigationTitle,
  isCaseInvestigation,
  outcome,
  workTitle,
} from "@/features/inbox/model"
import { inUse } from "@/features/inbox/visit"
import { RuleSuffix } from "@/features/rules/started-by"
import { mayBeByRule } from "@/features/rules/model"
import { cn } from "@/lib/utils"
import { CouldNotLoad, OverviewSection, quietLink } from "./overview-parts"

const SHOWN = 6
const ASK_EVERY_MS = 20_000

export type CaseWork = {
  running: InboxOut["running"]
  finished: InboxOut["finished"]
  /** The answer holds the newest of every case, so older ones of this case can be missing. */
  cut: boolean
}

/** What runs in the case and what ended since a time: the inbox's read, from the case's own time on. */
export function useCaseWork(caseId: string, since: string | undefined) {
  const query = useQuery({
    ...getInboxOptions({ query: { since } }),
    enabled: since !== undefined,
    placeholderData: keepPreviousData,
    refetchInterval: () => (inUse() ? ASK_EVERY_MS : false),
  })
  const { data } = query
  const work = React.useMemo<CaseWork | undefined>(
    () =>
      data && {
        running: data.running.filter((r) => r.case.id === caseId),
        finished: data.finished.filter((f) => f.case.id === caseId),
        cut: data.finished.length < data.finished_total,
      },
    [data, caseId]
  )
  return { query, work }
}

// UI-013: what happened in the case since the operator last looked at it, failures included.
export function CaseChanges({
  caseId,
  work,
  error,
  since,
  newFiles,
}: {
  caseId: string
  work: CaseWork | undefined
  error: unknown
  /** The last visit; null when there was none, and then this lists the newest jobs. */
  since: string | null
  /** "12" or "200+" files that came in since; null for none. */
  newFiles: string | null
}) {
  const sourceTitle = useSourceTitle()
  const [all, setAll] = React.useState(false)
  const title = since ? "Since you were last here" : "Latest jobs"
  if (!work)
    return error ? (
      <OverviewSection title={title}>
        <CouldNotLoad what="what changed" error={error} />
      </OverviewSection>
    ) : null
  const { running, finished, cut } = work
  if (!running.length && !finished.length && !newFiles && !cut) return null
  const shown = all ? finished : finished.slice(0, SHOWN)
  const line = "flex flex-wrap items-baseline gap-x-2 break-words"
  return (
    <OverviewSection title={title}>
      <ul className="flex flex-col gap-2">
        {running.map((r) => (
          <li key={r.id} className={line}>
            {r.kind === "investigation" ? (
              <Link
                to={
                  isCaseInvestigation(r)
                    ? "/cases/$caseId/investigations/$investigationId"
                    : "/cases/$caseId/geolocate/$investigationId"
                }
                params={{ caseId, investigationId: r.investigation_id }}
                className="min-w-0 hover:underline"
              >
                {investigationTitle(r)}
              </Link>
            ) : (
              <Link
                to="/cases/$caseId/jobs/$jobId"
                params={{ caseId, jobId: r.job_id }}
                className="min-w-0 hover:underline"
              >
                {workTitle(r, sourceTitle)}
              </Link>
            )}
            <span className="text-accent-foreground">
              {r.kind === "job" && r.status === "queued"
                ? "Queued"
                : "Running now"}
            </span>
          </li>
        ))}
        {shown.map((job) => {
          const { text, failed } = outcome(job)
          return (
            <li key={job.id} className={line}>
              <Link
                to="/cases/$caseId/jobs/$jobId"
                params={{ caseId, jobId: job.job_id }}
                className="min-w-0 hover:underline"
              >
                {workTitle(job, sourceTitle)}
              </Link>
              <span
                className={cn(
                  "min-w-0",
                  failed ? "text-destructive" : "text-muted-foreground"
                )}
              >
                {text}
                {mayBeByRule(job.recipe) ? (
                  <RuleSuffix jobId={job.job_id} />
                ) : null}
              </span>
            </li>
          )
        })}
        {newFiles ? (
          <li>
            <Link
              to="/cases/$caseId/evidence"
              params={{ caseId }}
              className="hover:underline"
            >
              {newFiles === "1" ? "1 new file" : `${newFiles} new files`} in
              Evidence
            </Link>
          </li>
        ) : null}
      </ul>
      {shown.length < finished.length ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          onClick={() => setAll(true)}
        >
          Show all {count(finished.length, "job")}
        </Button>
      ) : cut ? (
        <p className="text-sm text-muted-foreground">
          Older ones may be missing here.{" "}
          <Link
            to="/cases/$caseId/jobs"
            params={{ caseId }}
            className={quietLink}
          >
            Open Jobs
          </Link>
        </p>
      ) : null}
    </OverviewSection>
  )
}
