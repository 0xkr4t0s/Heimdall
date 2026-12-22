import * as React from "react"
import { useQueryClient } from "@tanstack/react-query"

import {
  getJobQueryKey,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import {
  TERMINAL_JOB,
  applyEvent,
  emptyLiveJob,
  type LiveJob,
  type RunEvent,
} from "./job-events"

/** Events after which the API's own view of the job has changed. */
const REFRESH = new Set(["job_status", "run_status", "waiting_for_input"])

/** Streams a job's events (CORE-003, UI-002). Replays history first, so it works for finished jobs too. */
export function useJobEvents(
  jobId: string,
  caseId: string,
  enabled = true
): LiveJob {
  const queryClient = useQueryClient()
  // Keyed by job, so switching jobs starts from empty without resetting state in the effect.
  const [state, setState] = React.useState<{ jobId: string; live: LiveJob }>({
    jobId,
    live: emptyLiveJob,
  })

  React.useEffect(() => {
    if (!enabled) return
    const source = new EventSource(`/api/jobs/${jobId}/events`, {
      withCredentials: true,
    })
    const refresh = () => {
      void queryClient.invalidateQueries({
        queryKey: getJobQueryKey({ path: { job_id: jobId } }),
      })
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
    }
    source.addEventListener("run_event", (message) => {
      const event = JSON.parse(
        (message as MessageEvent<string>).data
      ) as RunEvent
      setState((s) => ({
        jobId,
        live: applyEvent(s.jobId === jobId ? s.live : emptyLiveJob, event),
      }))
      if (REFRESH.has(event.type)) refresh()
      // The server ends the stream when the job finishes; closing here stops EventSource reconnecting.
      if (
        event.type === "job_status" &&
        TERMINAL_JOB.has(String(event.payload.status))
      )
        source.close()
    })
    return () => source.close()
  }, [jobId, caseId, enabled, queryClient])

  return state.jobId === jobId ? state.live : emptyLiveJob
}
