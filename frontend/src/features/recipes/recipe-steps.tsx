import { Link } from "@tanstack/react-router"

import type { RecipeBrief, RecipeStep } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { cn } from "@/lib/utils"
import { STEP_LABEL } from "./model"

/** The steps of a recipe's job, in order, with what each one left out and why (CORE-013). */
export function RecipeSteps({
  run,
  caseId,
}: {
  run: RecipeBrief
  caseId: string
}) {
  return (
    <ol aria-label="Steps" className="flex flex-col gap-2">
      {run.steps.map((step, i) => (
        <li key={step.key} className="flex gap-3">
          <span
            aria-hidden="true"
            className="w-4 shrink-0 text-right text-base text-muted-foreground tabular-nums"
          >
            {i + 1}
          </span>
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5">
              <span
                className={cn(
                  "text-base font-medium",
                  idle(step) && "font-normal text-muted-foreground"
                )}
              >
                {step.title}
              </span>
              <StepStatus status={step.status} />
              {step.investigation_id ? (
                <Link
                  to="/cases/$caseId/geolocate/$investigationId"
                  params={{ caseId, investigationId: step.investigation_id }}
                  className="text-sm text-accent-foreground hover:underline"
                >
                  Open geolocation
                </Link>
              ) : null}
            </div>
            {step.notes.map((note) => (
              <p
                key={note}
                className="text-sm break-words text-muted-foreground first-letter:uppercase"
              >
                {note}
              </p>
            ))}
          </div>
        </li>
      ))}
    </ol>
  )
}

/** A step nothing happens in: not yet, or not at all. */
function idle(step: RecipeStep): boolean {
  return ["pending", "skipped", "cancelled"].includes(step.status)
}

function StepStatus({ status }: { status: RecipeStep["status"] }) {
  if (status === "waiting") return <StateMark state="needs_you" />
  return (
    <span
      className={cn(
        "text-sm text-muted-foreground",
        status === "running" && "text-accent-foreground",
        status === "failed" && "text-destructive"
      )}
    >
      {STEP_LABEL[status]}
    </span>
  )
}
