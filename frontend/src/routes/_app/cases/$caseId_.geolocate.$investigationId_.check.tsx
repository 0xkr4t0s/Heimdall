import { createFileRoute } from "@tanstack/react-router"

import { CheckPage } from "@/features/geolocate/check-page"

type CheckSearch = { candidate?: string }

// UI-008 (docs/13-geolocation.md §11.3): checking a location. ?candidate= names the place; without
// it, the best one still open.
export const Route = createFileRoute(
  "/_app/cases/$caseId_/geolocate/$investigationId_/check"
)({
  staticData: { title: "Check a location" },
  validateSearch: (search: Record<string, unknown>): CheckSearch =>
    typeof search.candidate === "string" && search.candidate
      ? { candidate: search.candidate }
      : {},
  component: function Check() {
    const { caseId, investigationId } = Route.useParams()
    const { candidate } = Route.useSearch()
    return (
      <CheckPage
        key={investigationId}
        caseId={caseId}
        investigationId={investigationId}
        candidateId={candidate}
      />
    )
  },
})
