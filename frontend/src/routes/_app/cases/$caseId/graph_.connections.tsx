import { createFileRoute } from "@tanstack/react-router"

import { withStep } from "@/features/ask/model"
import { ConnectionsStepBar } from "@/features/ask/step-bar"
import { ConnectionsPage } from "@/features/connections/connections-page"
import { readConnections } from "@/features/connections/model"

// GRAPH-012: the same as /explore/connections, opened from this case.
export const Route = createFileRoute("/_app/cases/$caseId/graph_/connections")({
  staticData: { title: "Connections" },
  validateSearch: withStep(readConnections),
  component: function Section() {
    const { caseId } = Route.useParams()
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <div className="flex flex-col gap-4">
        <h2 className="text-lg font-semibold">How are these connected?</h2>
        {search.step ? (
          <ConnectionsStepBar
            step={search.step}
            search={search}
            caseId={caseId}
          />
        ) : null}
        <ConnectionsPage
          key={caseId}
          caseId={caseId}
          search={search}
          onSearchChange={(next) =>
            void navigate({ search: { ...next, step: search.step } })
          }
        />
      </div>
    )
  },
})
