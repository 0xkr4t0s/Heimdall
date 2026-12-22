import { createFileRoute } from "@tanstack/react-router"

import { ImportPage } from "@/features/import/import-page"

type ImportSearch = { sha?: string }

export const Route = createFileRoute("/_app/cases/$caseId/evidence_/import")({
  staticData: { title: "Import data" },
  // ?sha= is the file being imported, so that a reload or a link comes back to it.
  validateSearch: (search: Record<string, unknown>): ImportSearch =>
    typeof search.sha === "string" && /^[0-9a-f]{64}$/.test(search.sha)
      ? { sha: search.sha }
      : {},
  component: function Section() {
    const { caseId } = Route.useParams()
    const { sha } = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <ImportPage
        key={caseId}
        caseId={caseId}
        sha256={sha}
        onPick={(next) => void navigate({ search: next ? { sha: next } : {} })}
      />
    )
  },
})
