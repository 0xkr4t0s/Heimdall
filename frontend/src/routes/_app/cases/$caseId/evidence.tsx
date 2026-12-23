import { createFileRoute } from "@tanstack/react-router"

import { EvidencePage } from "@/features/evidence/evidence-page"
import {
  readEvidenceSearch,
  type EvidenceSearch,
} from "@/features/evidence/groups"

export const Route = createFileRoute("/_app/cases/$caseId/evidence")({
  staticData: { title: "Evidence" },
  // The search, the filters and the chosen item are in the address (UI-010).
  validateSearch: readEvidenceSearch,
  component: function Section() {
    const { caseId } = Route.useParams()
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <EvidencePage
        key={caseId}
        caseId={caseId}
        search={search}
        onSearchChange={(change) =>
          void navigate({
            search: (prev: EvidenceSearch) => ({ ...prev, ...change }),
            replace: true,
            resetScroll: false,
          })
        }
      />
    )
  },
})
