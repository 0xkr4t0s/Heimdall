import { createFileRoute } from "@tanstack/react-router"

import { EvidencePage } from "@/features/evidence/evidence-page"

export const Route = createFileRoute("/_app/cases/$caseId/evidence")({
  component: function Section() {
    const { caseId } = Route.useParams()
    return <EvidencePage caseId={caseId} />
  },
})
