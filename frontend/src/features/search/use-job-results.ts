import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"

import {
  getFusionQueryKey,
  jobResultsOptions,
  jobResultsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { LiveJob } from "@/features/jobs/job-events"

/** A job's results, refetched as result events stream in (UI-002), at most every 400 ms. Its fused
 * results (MV-004) are refetched with them. */
export function useJobResults(jobId: string, live: LiveJob) {
  const queryClient = useQueryClient()
  const results = useQuery(jobResultsOptions({ path: { job_id: jobId } }))
  const count = Object.values(live.runs).reduce((n, r) => n + r.results, 0)
  const status = live.status
  const pending = React.useRef<number | null>(null)

  React.useEffect(() => {
    if ((count === 0 && status === null) || pending.current !== null) return
    pending.current = window.setTimeout(() => {
      pending.current = null
      void queryClient.invalidateQueries({
        queryKey: jobResultsQueryKey({ path: { job_id: jobId } }),
      })
      void queryClient.invalidateQueries({
        queryKey: getFusionQueryKey({ path: { job_id: jobId } }),
      })
    }, 400)
  }, [count, status, jobId, queryClient])
  React.useEffect(
    () => () => {
      if (pending.current !== null) window.clearTimeout(pending.current)
    },
    []
  )

  return results
}
