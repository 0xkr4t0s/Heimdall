import { infiniteQueryOptions } from "@tanstack/react-query"

import {
  listEvidenceInfiniteQueryKey,
  listJobsInfiniteQueryKey,
  searchInfiniteQueryKey,
} from "./gen/@tanstack/react-query.gen"
import { listEvidence, listJobs, search } from "./gen/sdk.gen"
import type { SearchData } from "./gen/types.gen"

// Cursor-paginated lists (07 §1). Written by hand on top of the generated SDK: the generated
// infinite helpers mishandle a null first cursor. Query keys stay the generated ones.

export function evidenceInfiniteOptions(caseId: string) {
  const path = { case_id: caseId }
  return infiniteQueryOptions({
    queryKey: listEvidenceInfiniteQueryKey({ path }),
    queryFn: async ({ pageParam, signal }) =>
      (
        await listEvidence({
          path,
          query: pageParam ? { cursor: pageParam } : {},
          signal,
          throwOnError: true,
        })
      ).data,
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? null,
  })
}

export function jobsInfiniteOptions(caseId: string) {
  const path = { case_id: caseId }
  return infiniteQueryOptions({
    queryKey: listJobsInfiniteQueryKey({ path }),
    queryFn: async ({ pageParam, signal }) =>
      (
        await listJobs({
          path,
          query: pageParam ? { cursor: pageParam } : {},
          signal,
          throwOnError: true,
        })
      ).data,
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? null,
  })
}

export function searchInfiniteOptions(
  query: Omit<SearchData["query"], "cursor">
) {
  return infiniteQueryOptions({
    queryKey: searchInfiniteQueryKey({ query }),
    queryFn: async ({ pageParam, signal }) =>
      (
        await search({
          query: pageParam ? { ...query, cursor: pageParam } : query,
          signal,
          throwOnError: true,
        })
      ).data,
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? null,
  })
}
