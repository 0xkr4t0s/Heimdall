import { queryOptions } from "@tanstack/react-query"

import { liveDossier } from "@/api/gen/sdk.gen"
import type { DossierLiveBlock } from "@/api/gen/types.gen"
import { shows, type Block } from "./model"

/**
 * What one block shows now. Each block is asked for by itself, so that a slow one holds up no other,
 * and anew when what it shows is changed. The key has the generated ones' shape, so that whatever
 * refreshes the graph finds it (entities/invalidate.ts).
 */
export const liveBlockKey = (dossierId: string, block: Block) =>
  [
    { _id: "liveDossier", dossierId, block: block.id, shows: shows(block) },
  ] as const

export function liveBlockOptions(
  dossierId: string,
  block: Block,
  /** The API has the block as it is here. */
  known: boolean
) {
  return queryOptions({
    queryKey: liveBlockKey(dossierId, block),
    queryFn: async ({ signal }): Promise<DossierLiveBlock | null> => {
      const { data } = await liveDossier({
        path: { dossier_id: dossierId },
        query: { block: [block.id] },
        signal,
        throwOnError: true,
      })
      return data.blocks.at(0) ?? null
    },
    enabled: known,
  })
}
