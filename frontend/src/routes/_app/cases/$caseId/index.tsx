import { createFileRoute } from "@tanstack/react-router"

import { CaseOverview } from "@/features/cases/case-overview"

export const Route = createFileRoute("/_app/cases/$caseId/")({
  staticData: { title: "Overview" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <CaseOverview caseId={caseId} />
  },
})
