import { createFileRoute } from "@tanstack/react-router"

import { QuestionsPage } from "@/features/ask/questions-page"

// AI-015: the questions asked of this case.
export const Route = createFileRoute("/_app/cases/$caseId/ask")({
  staticData: { title: "Ask" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <QuestionsPage caseId={caseId} />
  },
})
