import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  agentToolsOptions,
  getCaseOptions,
  getInvestigationOptions,
  updateInvestigationMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut, InvestigationView } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { useToolTitles } from "@/features/adapters/tool-titles"
import { agentBusy, liveJobIds } from "./agent"
import { AgentBar } from "./agent-bar"
import { MapPane } from "./map-pane"
import { MediaPane } from "./media-pane"
import { statusText, SUBJECT_KIND, trailJobIds } from "./model"
import { PaneLayout } from "./pane-layout"
import { Pill, useGeointMutation, type Tone } from "./parts"
import { TrailPane } from "./trail-pane"
import { useGeointEvents } from "./use-geoint-events"

// UI-006, GEO-010, GEO-011 (docs/13-geolocation.md §11): the Geolocate workspace. Media, map and
// trail side by side in console density, under the bar that runs the agent. Everything can also be
// worked by hand.

const MAX_STEPS = 500
/** How often to look while the agent works. The runtime moves on after a job's stream has ended, so
 * the events alone would miss the step from one round to the next. */
const BUSY_REFRESH_MS = 3_000

const STATUS_TONE: Record<string, Tone> = {
  open: "accent",
  running: "ai",
  waiting: "accent",
  confirmed: "success",
  closed: "neutral",
}

export function GeolocatePage({
  caseId,
  investigationId,
}: {
  caseId: string
  investigationId: string
}) {
  const state = useQuery({
    ...getInvestigationOptions({
      path: { investigation_id: investigationId },
      query: { max_steps: MAX_STEPS },
    }),
    refetchInterval: (query) =>
      agentBusy(query.state.data?.investigation) ? BUSY_REFRESH_MS : false,
  })
  const [selectedClueId, setSelectedClueId] = React.useState<string | null>(
    null
  )
  const [selectedCandidateId, setSelectedCandidateId] = React.useState<
    string | null
  >(null)
  const jobIds = React.useMemo(
    () =>
      liveJobIds(
        state.data?.investigation.agent,
        trailJobIds(state.data?.steps ?? [])
      ),
    [state.data]
  )
  useGeointEvents(investigationId, jobIds)
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  // What the agent is offered, for the tools' names and what allowing outside tools would cover.
  const tools = useQuery(
    agentToolsOptions({ path: { investigation_id: investigationId } })
  )
  const offers = tools.data?.tools ?? []
  const installed = useToolTitles()
  const toolTitles = React.useMemo(
    () =>
      // The agent's own list leaves out what it isn't offered now; the trail may still name it.
      ({
        ...installed,
        ...Object.fromEntries(
          (tools.data?.tools ?? []).map((t) => [t.tool, t.title])
        ),
      }),
    [installed, tools.data]
  )

  if (
    state.isError ||
    (state.data && state.data.investigation.case_id !== caseId)
  ) {
    return (
      <div className="px-6 py-10 md:px-10">
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyTitle>Investigation not available</EmptyTitle>
            <EmptyDescription>
              {state.isError
                ? errorMessage(state.error)
                : "It belongs to another case."}
            </EmptyDescription>
          </EmptyHeader>
          <Link
            to="/cases/$caseId/evidence"
            params={{ caseId }}
            className="text-accent-foreground hover:underline"
          >
            Back to the case's evidence
          </Link>
        </Empty>
      </div>
    )
  }
  if (!state.data) {
    return (
      <div className="flex h-full flex-col gap-3 p-4">
        <Skeleton className="h-12 w-full" />
        <Skeleton className="flex-1" />
      </div>
    )
  }
  const { investigation, clues, candidates, steps, steps_total } = state.data
  const readOnly = investigation.status === "closed"

  return (
    <div
      data-density="console"
      className="flex h-svh min-h-0 flex-col max-md:h-[calc(100svh-3rem)]"
    >
      <Header investigation={investigation} kase={kase.data} />
      <AgentBar
        investigation={investigation}
        kase={kase.data}
        toolTitles={toolTitles}
      />
      <PaneLayout
        className="flex-1"
        left={
          <MediaPane
            investigation={investigation}
            clues={clues}
            selectedClueId={selectedClueId}
            onSelectClue={setSelectedClueId}
            readOnly={readOnly}
          />
        }
        centre={
          <MapPane
            investigation={investigation}
            candidates={candidates}
            clues={clues}
            selectedCandidateId={selectedCandidateId}
            onSelectCandidate={setSelectedCandidateId}
            onSelectClue={setSelectedClueId}
            readOnly={readOnly}
            steps={steps}
            solver={state.data.solver}
            toolTitles={toolTitles}
          />
        }
        right={
          <TrailPane
            investigation={investigation}
            steps={steps}
            stepsTotal={steps_total}
            clues={clues}
            candidates={candidates}
            readOnly={readOnly}
            kase={kase.data}
            offers={offers}
            toolTitles={toolTitles}
          />
        }
      />
    </div>
  )
}

function Header({
  investigation,
  kase,
}: {
  investigation: InvestigationView
  kase: CaseOut | undefined
}) {
  const caseId = investigation.case_id
  const update = useGeointMutation(
    investigation.id,
    updateInvestigationMutation()
  )
  const closed = investigation.status === "closed"
  const title =
    investigation.title ||
    `Geolocate ${(SUBJECT_KIND[investigation.subject_kind] ?? "media").toLowerCase()}`

  return (
    <header className="flex flex-wrap items-center gap-x-5 gap-y-2 border-b bg-card px-4 py-2.5">
      <div className="flex min-w-0 flex-col gap-0.5">
        <nav
          aria-label="Breadcrumb"
          className="flex gap-1.5 text-xs text-muted-foreground"
        >
          <Link
            to="/cases/$caseId"
            params={{ caseId }}
            className="max-w-56 truncate hover:text-foreground"
          >
            {kase?.title ?? "Case"}
          </Link>
          <span aria-hidden="true">/</span>
          <Link
            to="/cases/$caseId/evidence"
            params={{ caseId }}
            search={{ sha: investigation.subject_sha256 }}
            className="hover:text-foreground"
          >
            Evidence
          </Link>
        </nav>
        <h1 className="flex items-center gap-2.5 text-base font-semibold tracking-tight">
          <span className="truncate">{title}</span>
          <Pill tone={STATUS_TONE[investigation.status] ?? "neutral"}>
            {statusText(investigation)}
          </Pill>
        </h1>
      </div>
      <div className="flex-1" />
      <Button
        size="sm"
        variant="outline"
        disabled={update.isPending}
        onClick={() =>
          update.mutate({
            path: { investigation_id: investigation.id },
            body: { status: closed ? "open" : "closed" },
          })
        }
      >
        {closed ? "Reopen investigation" : "Close investigation"}
      </Button>
    </header>
  )
}
