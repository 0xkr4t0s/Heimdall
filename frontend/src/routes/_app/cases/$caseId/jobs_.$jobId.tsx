import { createFileRoute } from "@tanstack/react-router"

import { JobPage } from "@/features/jobs/job-page"
import { shaList } from "@/features/search/model"

type JobSearch = { crops?: string[] }

// docs/12-ui-design.md §8: a job's own view. Reverse search lives here (MV-001…009).
export const Route = createFileRoute("/_app/cases/$caseId/jobs_/$jobId")({
  staticData: { title: "Job" },
  validateSearch: (search: Record<string, unknown>): JobSearch => {
    const crops = shaList(search.crops)
    return crops.length ? { crops } : {}
  },
  component: function Job() {
    const { caseId, jobId } = Route.useParams()
    const { crops = [] } = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <JobPage
        caseId={caseId}
        jobId={jobId}
        crops={crops}
        onCropsChange={(next) =>
          void navigate({
            search: next.length ? { crops: next } : {},
            replace: true,
          })
        }
      />
    )
  },
})
