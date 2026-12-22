import { createFileRoute } from "@tanstack/react-router"

import { CaseMapPage } from "@/features/map/case-map-page"

// GEO-003 (part, MG.8a): confirmed geolocations and evidence GPS on the case's map.
export const Route = createFileRoute("/_app/cases/$caseId/map")({
  staticData: { title: "Map" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <CaseMapPage caseId={caseId} />
  },
})
