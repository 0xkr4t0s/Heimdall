import { infiniteQueryOptions } from "@tanstack/react-query"

import {
  listAlertsInfiniteQueryKey,
  listEvidenceGroupsInfiniteQueryKey,
  listEvidenceInfiniteQueryKey,
  listJobsInfiniteQueryKey,
  listRuleStartsInfiniteQueryKey,
  searchInfiniteQueryKey,
} from "./gen/@tanstack/react-query.gen"
import {
  listAlerts,
  listEvidence,
  listEvidenceGroups,
  listJobs,
  listRuleStarts,
  search,
} from "./gen/sdk.gen"
import type {
  ListAlertsData,
  ListEvidenceData,
  ListEvidenceGroupsData,
  ListRuleStartsData,
  SearchData,
} from "./gen/types.gen"

// Cursor-paginated lists (07 §1). Written by hand on top of the generated SDK: the generated
// infinite helpers mishandle a null first cursor. Query keys stay the generated ones.

export function alertsInfiniteOptions(
  query: Omit<NonNullable<ListAlertsData["query"]>, "cursor">
) {
  return infiniteQueryOptions({
    queryKey: listAlertsInfiniteQueryKey({ query }),
    queryFn: async ({ pageParam, signal }) =>
      (
        await listAlerts({
          query: pageParam ? { ...query, cursor: pageParam } : query,
          signal,
          throwOnError: true,
        })
      ).data,
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? null,
  })
}

export function evidenceInfiniteOptions(
  caseId: string,
  query: Omit<NonNullable<ListEvidenceData["query"]>, "cursor"> = {}
) {
  const path = { case_id: caseId }
  return infiniteQueryOptions({
    // Screens that ask for everything share one answer.
    queryKey: listEvidenceInfiniteQueryKey(
      Object.keys(query).length ? { path, query } : { path }
    ),
    queryFn: async ({ pageParam, signal }) =>
      (
        await listEvidence({
          path,
          query: pageParam ? { ...query, cursor: pageParam } : query,
          signal,
          throwOnError: true,
        })
      ).data,
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? null,
  })
}

export function evidenceGroupsInfiniteOptions(
  caseId: string,
  query: Omit<NonNullable<ListEvidenceGroupsData["query"]>, "cursor"> = {}
) {
  const path = { case_id: caseId }
  return infiniteQueryOptions({
    queryKey: listEvidenceGroupsInfiniteQueryKey({ path, query }),
    queryFn: async ({ pageParam, signal }) =>
      (
        await listEvidenceGroups({
          path,
          query: pageParam ? { ...query, cursor: pageParam } : query,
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

export function ruleStartsInfiniteOptions(
  query: Omit<NonNullable<ListRuleStartsData["query"]>, "cursor">
) {
  return infiniteQueryOptions({
    queryKey: listRuleStartsInfiniteQueryKey({ query }),
    queryFn: async ({ pageParam, signal }) =>
      (
        await listRuleStarts({
          query: pageParam ? { ...query, cursor: pageParam } : query,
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
