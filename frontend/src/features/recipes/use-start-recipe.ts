import { useMutation, useQueryClient } from "@tanstack/react-query"

import {
  listJobsQueryKey,
  startRecipeMutation,
} from "@/api/gen/@tanstack/react-query.gen"

/** CORE-013: starts a recipe and refreshes the case's jobs. */
export function useStartRecipe() {
  const queryClient = useQueryClient()
  return useMutation({
    ...startRecipeMutation(),
    onSuccess: (_, { path }) =>
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path }),
      }),
  })
}
