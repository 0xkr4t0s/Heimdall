import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import { getJobOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { RecipeBrief } from "@/api/gen/types.gen"
import { Skeleton } from "@/components/ui/skeleton"
import { isOverheadJob } from "@/features/map/overhead"
import { OverheadView } from "@/features/map/overhead-view"
import {
  RECIPE_TITLE,
  recipeRun,
  waitsForChoice,
} from "@/features/recipes/model"
import { RecipeSteps } from "@/features/recipes/recipe-steps"
import { StartedByRule } from "@/features/rules/started-by"
import { SATELLITE_TITLE, satelliteJob } from "@/features/satellite/model"
import { SatelliteView } from "@/features/satellite/satellite-view"
import { isKeyframesJob, isSearchJob } from "@/features/search/model"
import { ResultsView } from "@/features/search/results-view"
import { VideoWorkspace } from "@/features/search/video-workspace"
import { JobCard } from "./jobs-page"

function Steps({ run, caseId }: { run: RecipeBrief; caseId: string }) {
  return (
    <section className="rounded-xl border bg-card px-5 py-4">
      <RecipeSteps run={run} caseId={caseId} />
    </section>
  )
}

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
  const recipe = data ? recipeRun(data) : null
  // A recipe's job makes keyframes too, but asks for frames only once they are all there.
  const picks = data
    ? recipe
      ? waitsForChoice(data)
      : isKeyframesJob(data)
    : false
  const title = !data
    ? "Job"
    : picks
      ? "Pick frames to search"
      : isSearchJob(data)
        ? "Reverse search results"
        : isOverheadJob(data)
          ? "Overhead search results"
          : satellite
            ? (RECIPE_TITLE[data.recipe ?? ""] ?? SATELLITE_TITLE[satellite])
            : "Job"

  // The card says who started it by itself.
  const shownAsCard =
    data !== undefined &&
    !picks &&
    !isSearchJob(data) &&
    !isOverheadJob(data) &&
    !satellite

  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-col gap-0.5">
        <Link
          to="/cases/$caseId/jobs"
          params={{ caseId }}
          className="w-fit text-sm text-muted-foreground hover:text-foreground"
        >
          Jobs
        </Link>
        <h2 className="text-lg font-semibold">{title}</h2>
        {recipe && !shownAsCard ? <StartedByRule jobId={jobId} /> : null}
      </div>
      {job.isPending ? (
        <Skeleton className="h-64 w-full" />
      ) : job.isError || !data ? (
        <p className="text-destructive">{errorMessage(job.error)}</p>
      ) : picks ? (
        <VideoWorkspace
          job={data}
          cropShas={crops}
          onCropsChange={onCropsChange}
        />
      ) : isSearchJob(data) ? (
        <>
          {recipe ? <Steps run={recipe} caseId={caseId} /> : null}
          <ResultsView job={data} />
        </>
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
