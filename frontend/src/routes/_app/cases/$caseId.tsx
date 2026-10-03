import { createFileRoute } from "@tanstack/react-router"

import { CaseLayout } from "@/features/cases/case-layout"

export const Route = createFileRoute("/_app/cases/$caseId")({
  component: function CaseRoute() {
    const { caseId } = Route.useParams()
    return <CaseLayout caseId={caseId} />
  },
})
