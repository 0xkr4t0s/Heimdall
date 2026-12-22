import { createFileRoute } from "@tanstack/react-router"

import { AskBox } from "@/features/ask/ask-box"
import { withStep } from "@/features/ask/model"
import { ExplorerStepBar } from "@/features/ask/step-bar"
import { ExplorePage } from "@/features/explore/explore-page"
import { readSearch } from "@/features/explore/model"

// GRAPH-011: the same table as /explore, over this case.
export const Route = createFileRoute("/_app/cases/$caseId/explore")({
  staticData: { title: "Explorer" },
  validateSearch: withStep(readSearch),
  component: function Section() {
    const { caseId } = Route.useParams()
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <>
        {search.step ? (
          <ExplorerStepBar step={search.step} search={search} caseId={caseId} />
        ) : (
          <AskBox caseId={caseId} compact />
        )}
        <ExplorePage
          key={caseId}
          caseId={caseId}
          search={search}
          onSearchChange={(next) =>
            void navigate({ search: { ...next, step: search.step } })
          }
        />
      </>
    )
  },
})
