import { createFileRoute } from "@tanstack/react-router"

import { JobsPage } from "@/features/jobs/jobs-page"

export const Route = createFileRoute("/_app/cases/$caseId/jobs")({
  staticData: { title: "Jobs" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <JobsPage caseId={caseId} />
  },
})
