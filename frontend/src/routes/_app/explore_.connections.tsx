import { createFileRoute } from "@tanstack/react-router"

import { PageHeader } from "@/components/page-header"
import { ConnectionsPage } from "@/features/connections/connections-page"
import { readConnections } from "@/features/connections/model"

// GRAPH-012: over every case. The question is the address (features/connections/model.ts).
export const Route = createFileRoute("/_app/explore_/connections")({
  staticData: { title: "Connections" },
  validateSearch: readConnections,
  component: function Connections() {
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <>
        <PageHeader
          title="How are these connected?"
          description="The shortest chains of links between two things or two sets, in every case."
        />
        <div className="w-full px-6 py-7 md:px-10">
          <ConnectionsPage
            search={search}
            onSearchChange={(next) => void navigate({ search: next })}
          />
        </div>
      </>
    )
  },
})
