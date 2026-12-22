import * as React from "react"
import { useQueries, useQueryClient } from "@tanstack/react-query"

import { getJobOptions } from "@/api/gen/@tanstack/react-query.gen"
import { invalidateGraph } from "@/features/entities/invalidate"
import { TERMINAL_JOB } from "@/features/jobs/job-events"

/** Watches jobs started on a screen until they end, then reloads what they can have found. */
export function useJobsRefresh(jobIds: string[]) {
  const queryClient = useQueryClient()
  const ended = useQueries({
    queries: jobIds.map((id) => ({
      ...getJobOptions({ path: { job_id: id } }),
      refetchInterval: (q: { state: { data?: { status: string } } }) =>
        q.state.data && TERMINAL_JOB.has(q.state.data.status) ? false : 3000,
    })),
    combine: (results) =>
      results.filter((r) => r.data && TERMINAL_JOB.has(r.data.status)).length,
  })
  React.useEffect(() => {
    if (ended > 0) void invalidateGraph(queryClient)
  }, [ended, queryClient])
}
