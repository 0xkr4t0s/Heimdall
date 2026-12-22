import { useMutation, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { PivotOut } from "@/api/gen/types.gen"
import { shortHash } from "@/lib/format"

/** Why a pivot can't run in this case, or null when it can. */
export function pivotBlocked(
  pivot: PivotOut,
  noisyActions: boolean
): string | null {
  if (!pivot.enabled) return pivot.off_reason ?? "turned off"
  return pivot.noisy && !noisyActions
    ? "needs noisy actions on for this case"
    : null
}

/** The value a pivot runs on, with hashes shortened. */
export function pivotValue(pivot: PivotOut): string {
  return /^[0-9a-f]{64}$/.test(pivot.value)
    ? shortHash(pivot.value)
    : pivot.value
}

// GRAPH-007: starts a pivot's job and says so, with a link to the job.
export function useRunPivot(onJobStarted: (jobId: string) => void) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const create = useMutation(createJobMutation())
  const run = (caseId: string, pivot: PivotOut) =>
    create
      .mutateAsync({
        path: { case_id: caseId },
        body: { adapters: [pivot.adapter], input: pivot.input },
      })
      .then(
        (job) => {
          onJobStarted(job.job_id)
          void queryClient.invalidateQueries({
            queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
          })
          toast.success(`Started ${pivot.title}`, {
            action: {
              label: "Open job",
              onClick: () =>
                void navigate({
                  to: "/cases/$caseId/jobs/$jobId",
                  params: { caseId, jobId: job.job_id },
                }),
            },
          })
        },
        (e: unknown) => {
          toast.error(errorMessage(e))
        }
      )
  return { run, isPending: create.isPending, variables: create.variables }
}
