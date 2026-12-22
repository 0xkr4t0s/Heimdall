import { createFileRoute } from "@tanstack/react-router"

import { IncidentsPage } from "@/features/incidents/incidents-page"

type IncidentsSearch = { event?: string }

// MV-019 (W1.12): the images and videos of one event on one map and one timeline.
export const Route = createFileRoute("/_app/cases/$caseId/incidents")({
  staticData: { title: "Incidents" },
  // ?event= opens one incident; without it, the first of the case.
  validateSearch: (search: Record<string, unknown>): IncidentsSearch =>
    typeof search.event === "string" && search.event.length <= 80
      ? { event: search.event }
      : {},
  component: function Section() {
    const { caseId } = Route.useParams()
    const { event } = Route.useSearch()
    return <IncidentsPage caseId={caseId} eventId={event} />
  },
})
