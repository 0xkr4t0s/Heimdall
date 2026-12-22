import { createFileRoute } from "@tanstack/react-router"

import { QuestionPage } from "@/features/ask/question-page"

// AI-015: the same page as /ask/:id, in the case it is looked at from.
export const Route = createFileRoute("/_app/cases/$caseId/ask_/$questionId")({
  staticData: { title: "Question" },
  component: function Section() {
    const { caseId, questionId } = Route.useParams()
    return <QuestionPage questionId={questionId} caseId={caseId} />
  },
})
