import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { PlayIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { listEntityRecipesOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { RecipePivotOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { invalidateGraph } from "@/features/entities/invalidate"
import { askAgain, LastRunLine, recipeText } from "@/features/jobs/last-run"
import { shortHash } from "@/lib/format"
import { useStartRecipe } from "./use-start-recipe"

/** CORE-013: the recipes that can start from an entity, one click each. Nothing when none can. */
export function EntityRecipes({
  caseId,
  entityId,
  onJobStarted,
}: {
  caseId: string
  entityId: string
  onJobStarted: (jobId: string) => void
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const recipes = useQuery({
    ...listEntityRecipesOptions({ path: { entity_id: entityId } }),
    refetchInterval: (q) =>
      askAgain(
        q.state.data?.map((r) =>
          r.last_job?.waiting ? "needs_human" : r.last_job?.status
        ) ?? []
      ),
  })
  const start = useStartRecipe()
  const run = (r: RecipePivotOut) =>
    start.mutate(
      { path: { case_id: caseId }, body: { recipe: r.recipe, input: r.input } },
      {
        onSuccess: ({ job_id }) => {
          onJobStarted(job_id)
          void invalidateGraph(queryClient)
          toast.success(`Started ${r.title}`, {
            action: {
              label: "Open job",
              onClick: () =>
                void navigate({
                  to: "/cases/$caseId/jobs/$jobId",
                  params: { caseId, jobId: job_id },
                }),
            },
          })
        },
        onError: (e) => toast.error(errorMessage(e)),
      }
    )

  if (recipes.isError)
    return (
      <p className="text-base text-destructive">
        {errorMessage(recipes.error)}
      </p>
    )
  if (!recipes.data?.length) return null
  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-base font-semibold">Recipes</h3>
      <ul className="flex flex-col gap-1.5">
        {recipes.data.map((r) => {
          const asked = start.variables?.body
          const pending =
            start.isPending &&
            asked?.recipe === r.recipe &&
            JSON.stringify(asked.input) === JSON.stringify(r.input)
          return (
            <li
              key={`${r.recipe}:${r.value}`}
              className="flex items-center gap-3 rounded-lg border px-3 py-2"
            >
              <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                <span className="text-base font-medium">{r.title}</span>
                <span
                  className="truncate font-mono text-xs text-muted-foreground"
                  title={r.value}
                >
                  {/^[0-9a-f]{64}$/.test(r.value)
                    ? shortHash(r.value)
                    : r.value}
                </span>
                <span className="text-sm text-muted-foreground">
                  {r.enabled ? r.summary : `Off: ${r.off_reason}`}
                </span>
                {r.last_job ? (
                  <LastRunLine
                    caseId={caseId}
                    of={`${r.title} on ${r.value}`}
                    jobId={r.last_job.job_id}
                    at={r.last_job.created_at}
                    ended={recipeText(r.last_job)}
                  />
                ) : null}
              </div>
              <Button
                size="sm"
                variant="outline"
                aria-label={`Start ${r.title} on ${r.value}`}
                disabled={!r.enabled || start.isPending}
                onClick={() => run(r)}
              >
                {pending ? <Spinner /> : <PlayIcon />}
                Start
              </Button>
            </li>
          )
        })}
      </ul>
    </section>
  )
}
