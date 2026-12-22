import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"

import {
  askQuestionMutation,
  changeStepMutation,
  followUpQuestionMutation,
  getQuestionOptions,
  listQuestionsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { ended } from "./model"

const POLL_MS = 1500

/** A question, asked for again until it has ended. */
export function useQuestion(id: string, enabled = true) {
  return useQuery({
    ...getQuestionOptions({ path: { question_id: id } }),
    enabled,
    refetchInterval: (q) =>
      q.state.data && !q.state.data.ended_at ? POLL_MS : false,
  })
}

/** The questions, newest first: all, or those of a case. */
export function useQuestions(caseId?: string) {
  return useQuery({
    ...listQuestionsOptions({ query: caseId ? { case_id: caseId } : {} }),
    refetchInterval: (q) =>
      q.state.data?.items.some((i) => !ended(i.status)) ? 2 * POLL_MS : false,
  })
}

/** Every list of questions, whichever case it is of. */
export function useRefreshLists() {
  const queryClient = useQueryClient()
  return React.useCallback(
    () =>
      void queryClient.invalidateQueries({
        predicate: ({ queryKey: [key] }) =>
          (key as { _id?: string } | undefined)?._id === "listQuestions",
      }),
    [queryClient]
  )
}

/** Opens a question, in the case it is looked at from or on a page of its own. */
export function useOpenQuestion() {
  const navigate = useNavigate()
  return React.useCallback(
    (questionId: string, caseId?: string) =>
      caseId
        ? navigate({
            to: "/cases/$caseId/ask/$questionId",
            params: { caseId, questionId },
          })
        : navigate({ to: "/ask/$questionId", params: { questionId } }),
    [navigate]
  )
}

/** Each of these makes a new question; what follows is to open it. */
export function useAsk() {
  const onSuccess = useRefreshLists()
  return useMutation({ ...askQuestionMutation(), onSuccess })
}
export function useChangeStep() {
  const onSuccess = useRefreshLists()
  return useMutation({ ...changeStepMutation(), onSuccess })
}
export function useFollowUp() {
  const onSuccess = useRefreshLists()
  return useMutation({ ...followUpQuestionMutation(), onSuccess })
}
