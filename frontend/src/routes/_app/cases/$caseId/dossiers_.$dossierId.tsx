import { createFileRoute } from "@tanstack/react-router"

import { DossierPage } from "@/features/dossier/dossier-page"

// CORE-017: the dossier editor.
export const Route = createFileRoute(
  "/_app/cases/$caseId/dossiers_/$dossierId"
)({
  staticData: { title: "Dossier" },
  component: function Section() {
    const { caseId, dossierId } = Route.useParams()
    return <DossierPage key={dossierId} caseId={caseId} dossierId={dossierId} />
  },
})
