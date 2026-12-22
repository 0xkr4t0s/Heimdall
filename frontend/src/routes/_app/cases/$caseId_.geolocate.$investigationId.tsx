import { createFileRoute } from "@tanstack/react-router"

import { GeolocatePage } from "@/features/geolocate/geolocate-page"

// UI-006 (docs/13-geolocation.md §11): the Geolocate workspace. It sits outside the case layout so
// its three panes get the whole width; the header links back to the case.
export const Route = createFileRoute(
  "/_app/cases/$caseId_/geolocate/$investigationId"
)({
  staticData: { title: "Geolocate" },
  component: function Geolocate() {
    const { caseId, investigationId } = Route.useParams()
    return (
      <GeolocatePage
        key={investigationId}
        caseId={caseId}
        investigationId={investigationId}
      />
    )
  },
})
