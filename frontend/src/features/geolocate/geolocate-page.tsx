import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  getCaseOptions,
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
import { PlateSuggestions } from "@/features/plates/plate-suggestions"
import { StartedByRule } from "@/features/rules/started-by"
import { liveJobIds } from "./agent"
import { AgentBar } from "./agent-bar"
import { MapPane } from "./map-pane"
import { MediaPane } from "./media-pane"
import { SUBJECT_KIND, trailJobIds } from "./model"
import { PaneLayout } from "./pane-layout"
import { InvestigationMark, useGeointMutation } from "./parts"
import { TrailPane } from "./trail-pane"
import { useGeointEvents } from "./use-geoint-events"
import { useInvestigation } from "./use-investigation"

// UI-006, GEO-010, GEO-011 (docs/13-geolocation.md §11): the Geolocate workspace. Media, map and
// trail side by side in console density, under the bar that runs the agent. Everything can also be
// worked by hand.

export function GeolocatePage({
  caseId,
  investigationId,
}: {
  caseId: string
  investigationId: string
}) {
  const { state, toolTitles, offers } = useInvestigation(investigationId)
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
      <PlateSuggestions
        caseId={investigation.case_id}
        investigationId={investigation.id}
        clues={clues}
      />
      <PaneLayout
        className="flex-1"
        left={
          <MediaPane
            investigation={investigation}
            clues={clues}
            steps={steps}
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
        <h1 className="flex items-center gap-2.5 text-lg font-semibold tracking-tight">
          <span className="truncate">{title}</span>
          <InvestigationMark investigation={investigation} />
        </h1>
        <StartedByRule investigationId={investigation.id} />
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
