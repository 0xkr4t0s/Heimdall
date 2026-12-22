import { createFileRoute } from "@tanstack/react-router"

import { ReportPage } from "@/features/report/report-page"

// CORE-011 (W1.1): make a report of the case, and download the ones made before.
export const Route = createFileRoute("/_app/cases/$caseId/report")({
  staticData: { title: "Report" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <ReportPage caseId={caseId} />
  },
})
