import { queryOptions } from "@tanstack/react-query"

import { searchNearby } from "@/api/gen/sdk.gen"
import type { NearbyHit, NearbyIn } from "@/api/gen/types.gen"
import { addedOf, recordId } from "./add"

/** What Heimdall holds. A POST, which the generator only makes a mutation of; it asks nobody. */
export const heldOptions = (body: NearbyIn | null) =>
  queryOptions({
    queryKey: [{ _id: "searchNearby", body }] as const,
    queryFn: async ({ signal }) => {
      if (!body) throw new Error("the question isn't complete")
      return (await searchNearby({ body, signal, throwOnError: true })).data
    },
    enabled: body !== null,
    // It can take the server 20 seconds, so it isn't asked again for a look at another window.
    staleTime: 5 * 60_000,
    refetchOnWindowFocus: false,
  })

/** Which hits the case has already. */
export const addedOptions = (caseId: string, hits: NearbyHit[]) =>
  queryOptions({
    queryKey: [
      { _id: "nearbyAdded", caseId, hits: hits.map(recordId) },
    ] as const,
    queryFn: ({ signal }) => addedOf(caseId, hits, signal),
    enabled: hits.length > 0,
    // What was known stays while hits come in.
    placeholderData: (previous) => previous,
  })
