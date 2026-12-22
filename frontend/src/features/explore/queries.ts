import {
  infiniteQueryOptions,
  keepPreviousData,
  queryOptions,
  type QueryClient,
} from "@tanstack/react-query"

import { ApiError, errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  listPivotsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { explore, exploreCounts } from "@/api/gen/sdk.gen"
import type {
  ExploreCountsIn,
  ExploreIn,
  ExploreItem,
  ExplorePage,
  ExploreSet,
} from "@/api/gen/types.gen"
import { MAX_RUN_ENTITIES, type EntityPivots, type RunCase } from "./run-plan"

// The queries are POSTs, which the generator only makes mutations of. The keys have the generated
// ones' shape, so that whatever refreshes the graph finds them (entities/invalidate.ts).

export function exploreOptions(body: Omit<ExploreIn, "cursor">) {
  return infiniteQueryOptions({
    queryKey: [{ _id: "explore", body }] as const,
    queryFn: async ({ pageParam, signal }) =>
      (
        await explore({
          body: pageParam ? { ...body, cursor: pageParam } : body,
          signal,
          throwOnError: true,
        })
      ).data,
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? null,
    // The old rows stay, greyed, while a filter loads.
    placeholderData: keepPreviousData,
  })
}

export function exploreCountsOptions(body: ExploreCountsIn) {
  return queryOptions({
    queryKey: [{ _id: "exploreCounts", body }] as const,
    queryFn: async ({ signal }) =>
      (await exploreCounts({ body, signal, throwOnError: true })).data,
    placeholderData: keepPreviousData,
  })
}

/** The names of entities, by id. */
export function namesOptions(ids: string[]) {
  return queryOptions({
    queryKey: [{ _id: "explore", names: ids }] as const,
    queryFn: async ({ signal }) => {
      const { data } = await explore({
        body: { set: { ids }, limit: Math.max(1, ids.length) },
        signal,
        throwOnError: true,
      })
      return data.items
    },
    enabled: ids.length > 0,
  })
}

export class TooMany extends Error {
  readonly total: number
  constructor(total: number) {
    super(`too many entities: ${total}`)
    this.total = total
  }
}

/** Every entity of a set, or `TooMany` when there are more than `most`. */
export async function membersOf(
  set: ExploreSet,
  most: number,
  signal?: AbortSignal
): Promise<ExploreItem[]> {
  const items = new Map<string, ExploreItem>()
  let cursor: string | null = null
  do {
    const { data }: { data: ExplorePage } = await explore({
      // By name: an order that a running job doesn't change under the pages.
      body: {
        set,
        limit: 500,
        sort: [{ by: { field: "caption" } }],
        ...(cursor ? { cursor } : {}),
      },
      signal,
      throwOnError: true,
    })
    if (data.total > most) throw new TooMany(data.total)
    for (const item of data.items) items.set(item.id, item)
    cursor = data.next_cursor
  } while (cursor && items.size < most)
  return [...items.values()]
}

const AT_ONCE = 6

/** What can run on each entity of a set, and in which cases. */
export async function readPivots(
  queryClient: QueryClient,
  set: ExploreSet,
  signal: AbortSignal,
  onProgress: (done: number, total: number) => void
): Promise<{ found: EntityPivots[]; cases: RunCase[] }> {
  const members = await membersOf(set, MAX_RUN_ENTITIES, signal)
  onProgress(0, members.length)
  const cases = await Promise.all(
    [...new Set(members.map((m) => m.case.id))].map(async (id) => {
      const kase = await queryClient.fetchQuery({
        ...getCaseOptions({ path: { case_id: id } }),
        // Whether noisy actions are allowed has to be so now.
        staleTime: 0,
      })
      return {
        id,
        title: kase.title,
        noisyActions: kase.noisy_actions,
        archived: kase.status === "archived",
      }
    })
  )
  const found: EntityPivots[] = []
  let next = 0
  let done = 0
  const work = async () => {
    while (next < members.length) {
      signal.throwIfAborted()
      const at = next
      next += 1
      const member = members[at]
      const pivots = await queryClient.fetchQuery({
        ...listPivotsOptions({ path: { entity_id: member.id } }),
        staleTime: 0,
      })
      found[at] = { caseId: member.case.id, pivots }
      done += 1
      onProgress(done, members.length)
    }
  }
  await Promise.all(Array.from({ length: AT_ONCE }, work))
  return { found, cases }
}

/** What the API says is wrong, in full; ends with a full stop. */
export function errorText(error: unknown): string {
  const errors = error instanceof ApiError ? error.problem.errors : undefined
  const text = errors?.length
    ? [...new Set(errors.map((e) => e.msg))].join("; ")
    : errorMessage(error)
  return /[.!?]$/.test(text) ? text : `${text}.`
}
