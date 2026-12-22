import { createFileRoute } from "@tanstack/react-router"

import {
  GlobalSearchPage,
  type HitKind,
  type SearchParams,
} from "@/features/global-search/search-page"

const KINDS: readonly string[] = ["entity", "note", "evidence", "result"]

// CORE-007: /search?q=&case=&kind=
export const Route = createFileRoute("/_app/search")({
  staticData: { title: "Search" },
  validateSearch: (search: Record<string, unknown>): SearchParams => ({
    ...(typeof search.q === "string" && search.q.trim() ? { q: search.q } : {}),
    ...(typeof search.case === "string" && search.case
      ? { case: search.case }
      : {}),
    ...(typeof search.kind === "string" && KINDS.includes(search.kind)
      ? { kind: search.kind as HitKind }
      : {}),
  }),
  component: function Search() {
    const params = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <GlobalSearchPage
        params={params}
        onParamsChange={(next) => void navigate({ search: next })}
      />
    )
  },
})
