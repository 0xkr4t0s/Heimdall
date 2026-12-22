import { createFileRoute } from "@tanstack/react-router"

import { readNearby } from "@/features/nearby/model"
import { NearbyPage } from "@/features/nearby/nearby-page"

// GEO-030: what else was at a place at a time, asked from a location, an incident or the map.
export const Route = createFileRoute("/_app/cases/$caseId/map_/nearby")({
  staticData: { title: "What else was here" },
  validateSearch: readNearby,
  component: function Section() {
    const { caseId } = Route.useParams()
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <div className="flex flex-col gap-4">
        <h2 className="text-lg font-semibold">What else was here?</h2>
        <NearbyPage
          // Another place starts over; asking the outside sources about this one doesn't.
          key={`${caseId} ${search.at ?? ""}`}
          caseId={caseId}
          search={search}
          onSearchChange={(next) => void navigate({ search: next })}
        />
      </div>
    )
  },
})
