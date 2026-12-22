import { createFileRoute } from "@tanstack/react-router"

import { EvidencePage } from "@/features/evidence/evidence-page"

type EvidenceSearch = { sha?: string }

export const Route = createFileRoute("/_app/cases/$caseId/evidence")({
  staticData: { title: "Evidence" },
  // ?sha= opens one item, e.g. from a search result (CORE-007).
  validateSearch: (search: Record<string, unknown>): EvidenceSearch =>
    typeof search.sha === "string" && /^[0-9a-f]{64}$/.test(search.sha)
      ? { sha: search.sha }
      : {},
  component: function Section() {
    const { caseId } = Route.useParams()
    const { sha } = Route.useSearch()
    return <EvidencePage caseId={caseId} initialSha={sha} />
  },
})
