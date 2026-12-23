import * as React from "react"
import {
  keepPreviousData,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"

import {
  listProposalsOptions,
  listProposalsQueryKey,
  listStepsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { listSteps } from "@/api/gen/sdk.gen"
import type { StepView } from "@/api/gen/types.gen"
import { liveJobIds } from "@/features/geolocate/agent"
import { trailJobIds } from "@/features/geolocate/model"
import { useGeointEvents } from "@/features/geolocate/use-geoint-events"
import { useInvestigation } from "@/features/geolocate/use-investigation"
import { runIds } from "./model"

const PAGE = 1000
/** The steps before the newest are read again only once this many more have become older. */
const BLOCK = 250

/** The steps from the first up to `until`, which don't change any more. */
async function readSteps(
  investigationId: string,
  until: number,
  signal: AbortSignal
): Promise<StepView[]> {
  const steps: StepView[] = []
  for (;;) {
    const { data } = await listSteps({
      path: { investigation_id: investigationId },
      query: { after_seq: steps.at(-1)?.seq ?? 0, limit: PAGE },
      signal,
      throwOnError: true,
    })
    steps.push(...data.items)
    if (data.items.length < PAGE || steps[steps.length - 1].seq >= until)
      return steps
  }
}

/**
 * A case investigation with its whole trail and what it proposed. The trail is needed in full: it
 * names the runs whose proposals are this investigation's, and what was sent is counted from it.
 */
export function useRun(caseId: string, investigationId: string) {
  const queryClient = useQueryClient()
  const { state, toolTitles, offers } = useInvestigation(investigationId)
  const newest = state.data?.steps
  const missing = (newest?.[0]?.seq ?? 1) - 1
  const until = Math.ceil(missing / BLOCK) * BLOCK
  const earlier = useQuery({
    queryKey: [
      ...listStepsQueryKey({ path: { investigation_id: investigationId } }),
      until,
    ],
    queryFn: ({ signal }) => readSteps(investigationId, until, signal),
    enabled: missing > 0,
    staleTime: Infinity,
    placeholderData: keepPreviousData,
  })
  const steps = React.useMemo(() => {
    const first = newest?.[0]?.seq ?? 0
    return [
      ...(missing > 0 ? (earlier.data ?? []) : []).filter((s) => s.seq < first),
      ...(newest ?? []),
    ]
  }, [earlier.data, missing, newest])

  const jobIds = React.useMemo(
    () => liveJobIds(state.data?.investigation.agent, trailJobIds(steps)),
    [state.data, steps]
  )
  useGeointEvents(investigationId, jobIds)

  const proposals = useQuery(
    listProposalsOptions({ path: { case_id: caseId } })
  )
  // What it finds is written between two steps of the trail.
  const moved = `${state.data?.steps_total}:${state.data?.investigation.updated_at}`
  React.useEffect(() => {
    void queryClient.invalidateQueries({
      queryKey: listProposalsQueryKey({ path: { case_id: caseId } }),
    })
  }, [moved, caseId, queryClient])
  const own = React.useMemo(() => {
    const runs = runIds(steps)
    return (proposals.data?.items ?? []).filter((p) => runs.has(p.run_id))
  }, [proposals.data, steps])

  return {
    state,
    steps,
    /** Set while, or because, the trail is not whole. */
    gap: missing > 0 && !earlier.data ? { error: earlier.error } : null,
    proposals,
    own,
    toolTitles,
    offers,
  }
}
