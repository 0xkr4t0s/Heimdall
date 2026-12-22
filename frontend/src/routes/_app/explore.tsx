import { createFileRoute } from "@tanstack/react-router"

import { PageHeader } from "@/components/page-header"
import { AskBox } from "@/features/ask/ask-box"
import { withStep } from "@/features/ask/model"
import { ExplorerStepBar } from "@/features/ask/step-bar"
import { ExplorePage } from "@/features/explore/explore-page"
import { readSearch } from "@/features/explore/model"

// GRAPH-011: every case. The search is the address (features/explore/model.ts).
export const Route = createFileRoute("/_app/explore")({
  staticData: { title: "Explorer" },
  validateSearch: withStep(readSearch),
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
          {search.step ? (
            <ExplorerStepBar step={search.step} search={search} />
          ) : (
            <AskBox compact />
          )}
          <ExplorePage
            search={search}
            onSearchChange={(next) =>
              void navigate({ search: { ...next, step: search.step } })
            }
          />
        </div>
      </>
    )
  },
})
