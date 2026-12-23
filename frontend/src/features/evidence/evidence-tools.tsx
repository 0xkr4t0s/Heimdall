import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { PlayIcon, RotateCwIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  getCaseOptions,
  listEvidenceToolsOptions,
  listJobsQueryKey,
  listProposalsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut, EvidenceToolOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { invalidateGraph } from "@/features/entities/invalidate"
import {
  canGeolocate,
  GeolocateButton,
} from "@/features/geolocate/geolocate-button"
import { InvestigationMark } from "@/features/geolocate/parts"
import { fileKind } from "@/features/import/model"
import { askAgain, Outcome, runText } from "@/features/jobs/last-run"
import { hasText } from "@/features/proposals/extract-button"
import { KEYFRAMES } from "@/features/search/model"
import { cn } from "@/lib/utils"
import { useRefreshEvidence } from "./use-refresh-evidence"

const GROUPS: { answers: EvidenceToolOut["answers"]; title: string }[] = [
  { answers: "place", title: "Place it" },
  { answers: "find", title: "Find it elsewhere" },
  { answers: "read", title: "Read it" },
]

/**
 * The tools that take an evidence item, by the question they answer: each with Run, how its last run
 * on this item ended, or why it can't run (UI-011, GRAPH-007).
 */
export function EvidenceTools({ item }: { item: EvidenceOut }) {
  const caseId = item.case_id
  const tools = useQuery({
    ...listEvidenceToolsOptions({
      path: { sha256: item.sha256 },
      query: { case_id: caseId },
    }),
    refetchInterval: (q) =>
      askAgain(q.state.data?.tools.map((t) => t.last_run?.status) ?? []),
  })
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const archived = kase.data?.status === "archived"
  useRefreshAfterRuns(caseId, tools.data?.tools)

  if (tools.isPending)
    return (
      <div role="status" aria-label="Loading tools">
        <Skeleton className="h-40 w-full" />
      </div>
    )
  if (tools.isError && !tools.data)
    return (
      <div role="alert" className="flex flex-col items-start gap-2">
        <p className="text-sm text-destructive">
          The tools for this file couldn&apos;t be read:{" "}
          {errorMessage(tools.error)}
        </p>
        <Button
          variant="outline"
          size="sm"
          onClick={() => void tools.refetch()}
        >
          Try again
        </Button>
      </div>
    )

  const { investigation } = tools.data
  // What isn't a tool's run: a page of its own does it.
  const pages: Record<EvidenceToolOut["answers"], React.ReactNode[]> = {
    place: [],
    find: [],
    read: [],
  }
  if (canGeolocate(item.mime) && (investigation || !archived))
    pages.place.push(
      <Row key="geolocate" title="Work out where it was taken">
        {investigation ? (
          <Link
            to="/cases/$caseId/geolocate/$investigationId"
            params={{ caseId, investigationId: investigation.id }}
            aria-label="Open the investigation of where it was taken"
            className="underline-offset-4 hover:underline"
          >
            <InvestigationMark investigation={investigation} />
          </Link>
        ) : null}
        {archived ||
        (investigation && investigation.status !== "closed") ? null : (
          <GeolocateButton
            caseId={caseId}
            sha256={item.sha256}
            label={investigation ? "Start again" : "Start"}
            of="Work out where it was taken"
          />
        )}
      </Row>
    )
  if (item.mime.startsWith("image/") && !archived)
    pages.find.push(
      <Row key="search" title="Search a part of it, or on several engines">
        <Link
          to="/cases/$caseId/reverse-search"
          params={{ caseId }}
          search={{ images: [item.sha256] }}
          aria-label="Open the reverse search"
          className={cn(buttonVariants({ variant: "outline", size: "sm" }))}
        >
          Open
        </Link>
      </Row>
    )
  // The page fills its form in and starts nothing (AI-009).
  if (hasText(item.mime) && !archived)
    pages.read.push(
      <Row
        key="investigate"
        title="Start an investigation from it"
        detail="The agent proposes a plan first"
      >
        <Link
          to="/cases/$caseId/investigations"
          params={{ caseId }}
          search={{ sha: item.sha256 }}
          aria-label="Start an investigation from it"
          className={cn(buttonVariants({ variant: "outline", size: "sm" }))}
        >
          Start
        </Link>
      </Row>
    )
  if (fileKind(item) && !archived)
    pages.read.push(
      <Row key="import" title="Import into the graph">
        <Link
          to="/cases/$caseId/evidence/import"
          params={{ caseId }}
          search={{ sha: item.sha256 }}
          aria-label="Import into the graph"
          className={cn(buttonVariants({ variant: "outline", size: "sm" }))}
        >
          Import
        </Link>
      </Row>
    )

  const groups = GROUPS.map((g) => ({
    ...g,
    rows: [
      ...(g.answers === "place" ? pages.place : []),
      ...tools.data.tools
        .filter((t) => t.answers === g.answers && (t.last_run || !archived))
        .map((t) => (
          <ToolRow
            key={t.adapter}
            caseId={caseId}
            tool={t}
            archived={archived}
          />
        )),
      ...(g.answers === "place" ? [] : pages[g.answers]),
    ],
  })).filter((g) => g.rows.length)

  return (
    <section aria-label="Tools" className="flex flex-col gap-4 pt-1">
      {archived ? (
        <p className="text-sm text-muted-foreground">
          This case is archived. Reopen it to run tools.
        </p>
      ) : groups.length ? null : (
        <p className="text-sm text-muted-foreground">
          No tool takes this kind of file yet.
        </p>
      )}
      {groups.map((g) => (
        <section key={g.answers} aria-label={g.title}>
          <h3 className="border-b pb-1.5 text-sm font-semibold text-text-secondary">
            {g.title}
          </h3>
          <ul className="divide-y">{g.rows}</ul>
        </section>
      ))}
    </section>
  )
}

function Row({
  title,
  detail,
  children,
}: {
  title: string
  detail?: React.ReactNode
  children?: React.ReactNode
}) {
  return (
    <li className="flex min-h-11 items-center gap-3 py-1.5">
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="text-base">{title}</span>
        {detail ? (
          <span className="text-xs wrap-anywhere text-muted-foreground">
            {detail}
          </span>
        ) : null}
      </div>
      <div className="flex max-w-[50%] shrink-0 items-center gap-1.5 text-right">
        {children}
      </div>
    </li>
  )
}

function ToolRow({
  caseId,
  tool,
  archived,
}: {
  caseId: string
  tool: EvidenceToolOut
  archived: boolean
}) {
  const queryClient = useQueryClient()
  const start = useMutation({
    ...createJobMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      // Until the row shows the new run, its button stays off.
      return queryClient.invalidateQueries({
        predicate: (q) =>
          (q.queryKey[0] as { _id?: string } | undefined)?._id ===
          "listEvidenceTools",
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const { last_run: last } = tool
  const live = last !== null && askAgain([last.status]) !== false
  // The case being archived is said once, above the tools.
  const blocked = archived ? null : tool.blocked
  const hint =
    tool.adapter === KEYFRAMES ? "Then you pick the frames to search" : null
  const why = last?.status === "failed" ? last.error_message : null
  return (
    <Row
      title={tool.title}
      detail={
        blocked || last || hint ? (
          <>
            {hint ? <span className="block">{hint}</span> : null}
            {blocked ? <span className="block">Off: {blocked}</span> : null}
            {why ? <span className="line-clamp-2">{why}</span> : null}
            {last ? <Time value={last.finished_at ?? last.created_at} /> : null}
          </>
        ) : null
      }
    >
      {last ? (
        <Outcome
          caseId={caseId}
          jobId={last.job_id}
          of={tool.title}
          ended={runText(last)}
        />
      ) : null}
      {blocked || archived || live ? null : (
        <Button
          size={last ? "icon-sm" : "sm"}
          variant={last ? "ghost" : "outline"}
          aria-label={`Run ${tool.title}${last ? " again" : ""}`}
          title={last ? "Run again" : undefined}
          disabled={start.isPending}
          onClick={() =>
            start.mutate({
              path: { case_id: caseId },
              body: {
                adapters: [tool.adapter],
                input: tool.input,
                recipe: tool.recipe,
              },
            })
          }
        >
          {start.isPending ? (
            <Spinner />
          ) : last ? (
            <RotateCwIcon />
          ) : (
            <PlayIcon />
          )}
          {last ? null : "Run"}
        </Button>
      )}
    </Row>
  )
}

/** Reads again what a run that just ended can have added: files, entities and proposals. */
function useRefreshAfterRuns(
  caseId: string,
  tools: EvidenceToolOut[] | undefined
) {
  const queryClient = useQueryClient()
  const refreshEvidence = useRefreshEvidence(caseId)
  const live = (tools ?? []).flatMap(({ last_run: run }) =>
    run && askAgain([run.status]) !== false ? [run.run_id] : []
  )
  const before = React.useRef<string[]>([])
  const onLive = React.useEffectEvent((now: string[]) => {
    const ended = before.current.some((id) => !now.includes(id))
    before.current = now
    if (!ended) return
    void refreshEvidence()
    void invalidateGraph(queryClient)
    void queryClient.invalidateQueries({
      queryKey: listProposalsQueryKey({ path: { case_id: caseId } }),
    })
  })
  const key = live.join()
  React.useEffect(() => onLive(key ? key.split(",") : []), [key])
}
