import { createFileRoute } from "@tanstack/react-router"

import { ProposalsPage } from "@/features/proposals/proposals-page"

export const Route = createFileRoute("/_app/cases/$caseId/proposals")({
  staticData: { title: "Proposals" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <ProposalsPage caseId={caseId} />
  },
})
