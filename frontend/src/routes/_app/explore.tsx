import { createFileRoute } from "@tanstack/react-router"

import { PageHeader } from "@/components/page-header"
import { ExplorePage } from "@/features/explore/explore-page"
import { readSearch } from "@/features/explore/model"

// GRAPH-011: every case. The search is the address (features/explore/model.ts).
export const Route = createFileRoute("/_app/explore")({
  staticData: { title: "Explorer" },
  validateSearch: readSearch,
  component: function Explore() {
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <>
        <PageHeader
          title="Explorer"
          description="Every entity of every case in one table."
        />
        <div className="w-full px-6 py-7 md:px-10">
          <ExplorePage
            search={search}
            onSearchChange={(next) => void navigate({ search: next })}
          />
        </div>
      </>
    )
  },
})
