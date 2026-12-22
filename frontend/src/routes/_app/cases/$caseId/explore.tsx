import { createFileRoute } from "@tanstack/react-router"

import { ExplorePage } from "@/features/explore/explore-page"
import { readSearch } from "@/features/explore/model"

// GRAPH-011: the same table as /explore, over this case.
export const Route = createFileRoute("/_app/cases/$caseId/explore")({
  staticData: { title: "Explorer" },
  validateSearch: readSearch,
  component: function Section() {
    const { caseId } = Route.useParams()
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <ExplorePage
        key={caseId}
        caseId={caseId}
        search={search}
        onSearchChange={(next) => void navigate({ search: next })}
      />
    )
  },
})
