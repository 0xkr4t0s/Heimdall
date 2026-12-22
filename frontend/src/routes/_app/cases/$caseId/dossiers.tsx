import { createFileRoute } from "@tanstack/react-router"

import { DossiersPage } from "@/features/dossier/dossiers-page"

export const Route = createFileRoute("/_app/cases/$caseId/dossiers")({
  staticData: { title: "Dossiers" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <DossiersPage caseId={caseId} />
  },
})
