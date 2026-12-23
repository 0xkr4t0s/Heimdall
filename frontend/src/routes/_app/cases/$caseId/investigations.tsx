import { createFileRoute } from "@tanstack/react-router"

import { InvestigationsPage } from "@/features/investigations/start-page"

type StartSearch = { goal?: string; sha?: string }

// AI-009: a case's investigations, and the form for a new one.
export const Route = createFileRoute("/_app/cases/$caseId/investigations")({
  staticData: { title: "Investigations" },
  // ?goal= and ?sha= fill the form in, from the question box or an item of evidence with text. They
  // start nothing.
  validateSearch: (search: Record<string, unknown>): StartSearch => ({
    ...(typeof search.goal === "string" && search.goal
      ? { goal: search.goal.slice(0, 4000) }
      : {}),
    ...(typeof search.sha === "string" && /^[0-9a-f]{64}$/.test(search.sha)
      ? { sha: search.sha }
      : {}),
  }),
  component: function Section() {
    const { caseId } = Route.useParams()
    const { goal, sha } = Route.useSearch()
    return <InvestigationsPage caseId={caseId} goal={goal} sha={sha} />
  },
})
