import type { QueryClient } from "@tanstack/react-query"

// Queries a merge, undo or split, or a finished job, can change (GRAPH-003/004, GRAPH-006, GRAPH-011,
// GRAPH-012, GRAPH-013, INV-006, INV-011, UI-011).
const GRAPH_QUERIES = new Set([
  "getEntity",
  "listEntities",
  "getGraph",
  "getGraphFacets",
  "listPivots",
  "listEntityRecipes",
  "listMerges",
  "listMergeSuggestions",
  "listCrossCaseMatches",
  "listEntityCrossCaseMatches",
  "getCaseSanctions",
  "getEntitySanctions",
  "getCaseReference",
  "getEntityReference",
  "explore",
  "exploreCounts",
  "entityAcross",
  "exploreChains",
  "liveDossier",
])

export function invalidateGraph(queryClient: QueryClient) {
  return queryClient.invalidateQueries({
    predicate: (q) =>
      GRAPH_QUERIES.has(
        (q.queryKey[0] as { _id?: string } | undefined)?._id ?? ""
      ),
  })
}
