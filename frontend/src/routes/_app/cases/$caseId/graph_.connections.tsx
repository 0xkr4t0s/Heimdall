import { createFileRoute } from "@tanstack/react-router"

import { ConnectionsPage } from "@/features/connections/connections-page"
import { readConnections } from "@/features/connections/model"

// GRAPH-012: the same as /explore/connections, opened from this case.
export const Route = createFileRoute("/_app/cases/$caseId/graph_/connections")({
  staticData: { title: "Connections" },
  validateSearch: readConnections,
  component: function Section() {
    const { caseId } = Route.useParams()
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <div className="flex flex-col gap-4">
        <h2 className="text-lg font-semibold">How are these connected?</h2>
        <ConnectionsPage
          key={caseId}
          caseId={caseId}
          search={search}
          onSearchChange={(next) => void navigate({ search: next })}
        />
      </div>
    )
  },
})
