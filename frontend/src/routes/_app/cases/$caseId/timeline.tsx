import { createFileRoute } from "@tanstack/react-router"

import { TimelinePage } from "@/features/timeline/timeline-page"

// MV-018 (W1.4): when each image and video of the case was made, and what says so.
export const Route = createFileRoute("/_app/cases/$caseId/timeline")({
  staticData: { title: "Timeline" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <TimelinePage caseId={caseId} />
  },
})
