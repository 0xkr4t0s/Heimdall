import { createFileRoute } from "@tanstack/react-router"

import { PageHeader } from "@/components/page-header"
import { QuestionPage } from "@/features/ask/question-page"

// AI-015: one question, its answer and the steps under it.
export const Route = createFileRoute("/_app/ask_/$questionId")({
  staticData: { title: "Question" },
  component: function Question() {
    const { questionId } = Route.useParams()
    return (
      <>
        <PageHeader title="Question" />
        <div className="w-full px-6 py-7 md:px-10">
          <QuestionPage questionId={questionId} />
        </div>
      </>
    )
  },
})
