import * as React from "react"
import { useQueryClient } from "@tanstack/react-query"

import { getInvestigationQueryKey } from "@/api/gen/@tanstack/react-query.gen"
import { TERMINAL_JOB, type RunEvent } from "@/features/jobs/job-events"

/**
 * Live updates for an investigation (07 §4): an `ai` run that changes it sends a `geoint` event on
 * its job's stream. The jobs to listen to are the ones the trail names, so this follows the agent's
 * rounds and tool calls once they exist; the operator's own changes refresh through their mutations.
 */
export function useGeointEvents(investigationId: string, jobIds: string[]) {
  const queryClient = useQueryClient()
  const key = jobIds.join(",")
  React.useEffect(() => {
    if (!key) return
    const refresh = () =>
      void queryClient.invalidateQueries({
        queryKey: getInvestigationQueryKey({
          path: { investigation_id: investigationId },
        }),
      })
    const sources = key.split(",").map((jobId) => {
      const source = new EventSource(`/api/jobs/${jobId}/events`, {
        withCredentials: true,
      })
      // The stream replays the job's history first; only events newer than that should refetch.
      let live = false
      const settle = window.setTimeout(() => (live = true), 1500)
      source.addEventListener("run_event", (message) => {
        const event = JSON.parse(
          (message as MessageEvent<string>).data
        ) as RunEvent
        if (
          live &&
          event.type === "geoint" &&
          event.payload.investigation_id === investigationId
        )
          refresh()
        if (
          event.type === "job_status" &&
          TERMINAL_JOB.has(String(event.payload.status))
        ) {
          // The server ends the stream here; closing stops EventSource reconnecting.
          source.close()
          if (live) refresh()
        }
      })
      return { source, settle }
    })
    return () => {
      for (const { source, settle } of sources) {
        window.clearTimeout(settle)
        source.close()
      }
    }
  }, [investigationId, key, queryClient])
}
