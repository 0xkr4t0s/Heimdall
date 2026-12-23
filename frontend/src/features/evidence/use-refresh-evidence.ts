import { useQueryClient } from "@tanstack/react-query"

import {
  listEvidenceInfiniteQueryKey,
  listNearDuplicatesQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"

/** Reads the case's evidence again, after a file was added. */
export function useRefreshEvidence(caseId: string) {
  const queryClient = useQueryClient()
  const path = { case_id: caseId }
  return () =>
    Promise.all([
      queryClient.invalidateQueries({
        queryKey: listEvidenceInfiniteQueryKey({ path }),
      }),
      queryClient.invalidateQueries({
        queryKey: listNearDuplicatesQueryKey({ path }),
      }),
    ])
}
