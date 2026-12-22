import { createFileRoute } from "@tanstack/react-router"

import { GraphPage } from "@/features/graph/graph-page"

type GraphSearch = { root?: string }

export const Route = createFileRoute("/_app/cases/$caseId/graph")({
  staticData: { title: "Graph" },
  // ?root= opens one entity's network instead of the whole case (GRAPH-005).
  validateSearch: (search: Record<string, unknown>): GraphSearch =>
    typeof search.root === "string" && search.root.length <= 80
      ? { root: search.root }
      : {},
  component: function Section() {
    const { caseId } = Route.useParams()
    const { root } = Route.useSearch()
    return <GraphPage key={root ?? ""} caseId={caseId} root={root} />
  },
})
