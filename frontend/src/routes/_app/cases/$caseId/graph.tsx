import { createFileRoute } from "@tanstack/react-router"

import { GraphPage } from "@/features/graph/graph-page"
import { MAX_GRAPH_IDS } from "@/features/graph/model"

type GraphSearch = { root?: string; ids?: string[] }

const isId = (v: unknown): v is string =>
  typeof v === "string" && v.length > 0 && v.length <= 80

export const Route = createFileRoute("/_app/cases/$caseId/graph")({
  staticData: { title: "Graph" },
  // ?root= opens one entity's network instead of the whole case (GRAPH-005), ?ids=
  // some entities the Explorer found and the links between them (GRAPH-011).
  validateSearch: (search: Record<string, unknown>): GraphSearch => {
    if (isId(search.root)) return { root: search.root }
    const ids = Array.isArray(search.ids) ? search.ids.filter(isId) : []
    return ids.length ? { ids: [...new Set(ids)].slice(0, MAX_GRAPH_IDS) } : {}
  },
  component: function Section() {
    const { caseId } = Route.useParams()
    const { root, ids } = Route.useSearch()
    return (
      <GraphPage
        key={root ?? ids?.join() ?? ""}
        caseId={caseId}
        root={root}
        ids={ids}
      />
    )
  },
})
