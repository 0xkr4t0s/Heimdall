import { createFileRoute } from "@tanstack/react-router"

import { HandoffPage } from "@/features/jobs/handoff-page"

// UI-003, docs/12-ui-design.md §8. Not nested in the jobs list: it takes the whole workspace.
export const Route = createFileRoute(
  "/_app/cases/$caseId/jobs_/$jobId_/handoff/$runId"
)({
  staticData: { title: "Live browser" },
  component: function Handoff() {
    const { caseId, jobId, runId } = Route.useParams()
    return <HandoffPage caseId={caseId} jobId={jobId} runId={runId} />
  },
})
