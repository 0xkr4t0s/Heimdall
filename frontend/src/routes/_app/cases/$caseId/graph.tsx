import { createFileRoute } from "@tanstack/react-router"

import { CaseSectionEmpty } from "@/features/cases/case-section-empty"

export const Route = createFileRoute("/_app/cases/$caseId/graph")({
  component: () => <CaseSectionEmpty section="graph" />,
})
