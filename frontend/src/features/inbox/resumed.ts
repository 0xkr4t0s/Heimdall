import type { QueryClient } from "@tanstack/react-query"

import { getInboxQueryKey } from "@/api/gen/@tanstack/react-query.gen"
import type { InboxOut } from "@/api/gen/types.gen"

const AGAIN_MS = 500
const GIVE_UP_MS = 10_000

/**
 * Reads the inbox until a resumed run has left it. The API only passes the resume on, and the run
 * itself goes on up to half a second later: a single read right after the answer still finds it
 * waiting. The usual reading takes over when a run takes longer than ten seconds.
 */
export async function readUntilResumed(
  queryClient: QueryClient,
  runId: string
): Promise<void> {
  const queryKey = getInboxQueryKey()
  const waitsSince = () =>
    queryClient
      .getQueriesData<InboxOut>({ queryKey, type: "active" })
      .flatMap(([, out]) => out?.waiting ?? [])
      .find((w) => w.kind === "run" && w.run_id === runId)?.since
  const before = waitsSince()
  const giveUpAt = performance.now() + GIVE_UP_MS
  await queryClient.invalidateQueries({ queryKey })
  while (
    before !== undefined &&
    waitsSince() === before &&
    performance.now() < giveUpAt
  ) {
    await new Promise((resolve) => setTimeout(resolve, AGAIN_MS))
    await queryClient.invalidateQueries({ queryKey })
  }
}
