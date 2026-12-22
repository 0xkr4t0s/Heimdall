// Server-side recipes (CORE-013, docs/07-api-spec.md §3): pure helpers over a recipe's job.
import type { JobOut, RecipeBrief, RecipeStep } from "@/api/gen/types.gen"
import type { Status } from "@/components/status-badge"

/** Recipes with a name of their own on screens. The first two are the browser's own tags for a
 * plain job; the rest are the server's recipes. */
export const RECIPE_TITLE: Record<string, string> = {
  reverse_video_search: "Reverse video search",
  reverse_image_search: "Reverse image search",
  domain_pivot: "Domain pivot",
  username_sweep: "Username sweep",
  new_video: "New video",
  site_watch: "Site watch",
  nearby: "What else was here",
}

/** The recipe a job runs on the server, or null for any other job. */
export function recipeRun(job: JobOut): RecipeBrief | null {
  return job.recipe_run ?? null
}

/** The recipe stands still until the operator chooses. */
export function waitsForChoice(job: JobOut): boolean {
  return recipeRun(job)?.phase === "waiting"
}

/** The badge of a job: a recipe that waits needs the operator, though the job itself runs. */
export function shownStatus(job: JobOut, status: string = job.status): Status {
  return (
    status === "running" && waitsForChoice(job) ? "needs_human" : status
  ) as Status
}

/** What a recipe was started on, for its title. */
export function recipeSubject(job: JobOut): string | null {
  for (const key of ["domain", "username", "url"]) {
    const value = job.input[key]
    if (typeof value === "string" && value) return value
  }
  return null
}

/** What `new_video` was started with that can still change when it asks for frames. */
export function startedWith(job: JobOut): {
  engines: string[] | null
  geolocate: boolean
} {
  const { engines, geolocate } = job.input
  const names = Array.isArray(engines)
    ? engines.filter((name) => typeof name === "string")
    : []
  return {
    engines: names.length ? names : null,
    geolocate: geolocate === true,
  }
}

export const STEP_LABEL: Record<RecipeStep["status"], string> = {
  pending: "To come",
  running: "Running",
  waiting: "Needs you",
  done: "Done",
  failed: "Failed",
  skipped: "Skipped",
  cancelled: "Cancelled",
}
