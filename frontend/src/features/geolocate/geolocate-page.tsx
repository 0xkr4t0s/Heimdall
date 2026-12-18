import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  getInvestigationOptions,
  updateInvestigationMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { InvestigationView } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { MapPane } from "./map-pane"
import { MediaPane } from "./media-pane"
import {
  budgetLine,
  INVESTIGATION_STATUS,
  SUBJECT_KIND,
  trailJobIds,
} from "./model"
import { PaneLayout } from "./pane-layout"
import { Pill, useGeointMutation, type Tone } from "./parts"
import { TrailPane } from "./trail-pane"
import { useGeointEvents } from "./use-geoint-events"

// UI-006, GEO-010 (docs/13-geolocation.md §11): the Geolocate workspace, worked by hand. Media,
// map and trail side by side in console density. Mode and budget are shown as the investigation
// has them; the controls that run the agent come with it (MG.8b).

const MAX_STEPS = 500

const STATUS_TONE: Record<string, Tone> = {
  open: "accent",
  running: "ai",
  waiting: "accent",
  confirmed: "success",
  closed: "neutral",
}

const POLICY: Record<string, string> = {
  hosted: "Claude API",
  local_only: "Local model only",
  disabled: "Off",
}

const MODE: Record<string, string> = { autopilot: "Autopilot", step: "Step" }

export function GeolocatePage({
  caseId,
  investigationId,
}: {
  caseId: string
  investigationId: string
}) {
  const state = useQuery(
    getInvestigationOptions({
      path: { investigation_id: investigationId },
      query: { max_steps: MAX_STEPS },
    })
  )
  const [selectedClueId, setSelectedClueId] = React.useState<string | null>(
    null
  )
  const [selectedCandidateId, setSelectedCandidateId] = React.useState<
    string | null
  >(null)
  const jobIds = React.useMemo(
    () => trailJobIds(state.data?.steps ?? []),
    [state.data?.steps]
  )
  useGeointEvents(investigationId, jobIds)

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
      <Header investigation={investigation} />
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
          />
        }
      />
    </div>
  )
}

function Header({ investigation }: { investigation: InvestigationView }) {
  const caseId = investigation.case_id
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const update = useGeointMutation(
    investigation.id,
    updateInvestigationMutation()
  )
  const { budget, used } = investigation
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
            {kase.data?.title ?? "Case"}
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
            {INVESTIGATION_STATUS[investigation.status] ?? investigation.status}
          </Pill>
        </h1>
      </div>
      <div className="flex-1" />
      <dl
        aria-label="Investigation settings"
        className="flex flex-wrap gap-x-5 gap-y-1 text-xs"
      >
        <Fact
          term="Mode"
          value={MODE[investigation.mode] ?? investigation.mode}
        />
        <Fact
          term="Rounds"
          value={budgetLine(used.rounds, budget.max_rounds)}
        />
        <Fact
          term="Tool calls"
          value={budgetLine(used.tool_calls, budget.max_tool_calls)}
        />
        <Fact
          term="Input tokens"
          value={budgetLine(used.input_tokens, budget.max_input_tokens)}
        />
        <Fact
          term="AI for this case"
          value={
            kase.data
              ? (POLICY[kase.data.llm_policy] ?? kase.data.llm_policy)
              : "…"
          }
        />
      </dl>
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

function Fact({ term, value }: { term: string; value: string }) {
  return (
    <div className="flex flex-col">
      <dt className="text-muted-foreground">{term}</dt>
      <dd className="font-medium tabular-nums">{value}</dd>
    </div>
  )
}
