import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import { getJobOptions } from "@/api/gen/@tanstack/react-query.gen"
import { Skeleton } from "@/components/ui/skeleton"
import { isOverheadJob } from "@/features/map/overhead"
import { OverheadView } from "@/features/map/overhead-view"
import { SATELLITE_TITLE, satelliteJob } from "@/features/satellite/model"
import { SatelliteView } from "@/features/satellite/satellite-view"
import { isKeyframesJob, isSearchJob } from "@/features/search/model"
import { ResultsView } from "@/features/search/results-view"
import { VideoWorkspace } from "@/features/search/video-workspace"
import { JobCard } from "./jobs-page"

/** One job: the video workspace for keyframes, results for a reverse search, the heat
 * layer for an overhead search, the pictures for a satellite job, else its runs. */
export function JobPage({
  caseId,
  jobId,
  crops,
  onCropsChange,
}: {
  caseId: string
  jobId: string
  crops: string[]
  onCropsChange: (crops: string[]) => void
}) {
  const job = useQuery(getJobOptions({ path: { job_id: jobId } }))
  const data = job.data
  const satellite = data ? satelliteJob(data) : null
  const title = !data
    ? "Job"
    : isKeyframesJob(data)
      ? "Pick frames to search"
      : isSearchJob(data)
        ? "Reverse search results"
        : isOverheadJob(data)
          ? "Overhead search results"
          : satellite
            ? SATELLITE_TITLE[satellite]
            : "Job"

  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-col gap-0.5">
        <Link
          to="/cases/$caseId/jobs"
          params={{ caseId }}
          className="w-fit text-[13px] text-muted-foreground hover:text-foreground"
        >
          Jobs
        </Link>
        <h2 className="text-lg font-semibold">{title}</h2>
      </div>
      {job.isPending ? (
        <Skeleton className="h-64 w-full" />
      ) : job.isError || !data ? (
        <p className="text-destructive">{errorMessage(job.error)}</p>
      ) : isKeyframesJob(data) ? (
        <VideoWorkspace
          job={data}
          cropShas={crops}
          onCropsChange={onCropsChange}
        />
      ) : isSearchJob(data) ? (
        <ResultsView job={data} />
      ) : isOverheadJob(data) ? (
        <OverheadView job={data} />
      ) : satellite ? (
        <SatelliteView job={data} />
      ) : (
        <JobCard job={data} caseId={caseId} defaultOpen />
      )}
    </div>
  )
}
