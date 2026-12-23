import { createFileRoute } from "@tanstack/react-router"

import { RunPage } from "@/features/investigations/run-page"

// AI-009 (docs/13-geolocation.md §4.8): one case investigation, outside the case layout so that its
// three columns get the whole width.
export const Route = createFileRoute(
  "/_app/cases/$caseId_/investigations/$investigationId"
)({
  staticData: { title: "Investigation" },
  component: function Investigation() {
    const { caseId, investigationId } = Route.useParams()
    return (
      <RunPage
        key={investigationId}
        caseId={caseId}
        investigationId={investigationId}
      />
    )
  },
})
