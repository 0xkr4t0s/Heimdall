import * as React from "react"

import {
  approvePlanMutation,
  sendBackPlanMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CaseInvestigationView,
  InvestigationPlan,
  InvestigationPlanStep,
} from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import { Textarea } from "@/components/ui/textarea"
import { allVisible } from "@/features/code/model"
import { useGeointMutation } from "@/features/geolocate/parts"
import { listed } from "@/features/inbox/model"
import { cn } from "@/lib/utils"
import { planProgress, type Lookup, type PlanProgress } from "./model"

// AI-009, docs/13 §4.8: nothing that runs as a job runs before the operator approved a plan, and then
// only what it names. What a step would send is approved with it, so it is said at the step.

const PRIVATE_KIND: Record<
  NonNullable<InvestigationPlanStep["private"]>[number]["kind"],
  string
> = {
  name: "Name",
  address: "Address",
  contact: "Contact",
  number: "Number",
  note: "From a note",
  evidence: "Evidence",
}

export function PlanReview({
  investigation: inv,
  plan,
  canRun,
}: {
  investigation: CaseInvestigationView
  plan: InvestigationPlan
  /** The case lets a hosted model go on. */
  canRun: boolean
}) {
  const id = React.useId()
  const [leftOut, setLeftOut] = React.useState<ReadonlySet<number>>(new Set())
  const [note, setNote] = React.useState("")
  const approve = useGeointMutation(inv.id, approvePlanMutation())
  const sendBack = useGeointMutation(inv.id, sendBackPlanMutation())
  const pending = approve.isPending || sendBack.isPending
  const kept = plan.steps.length - leftOut.size
  const path = { investigation_id: inv.id }
  const toggle = (n: number) =>
    setLeftOut((was) => {
      const next = new Set(was)
      if (!next.delete(n)) next.add(n)
      return next
    })

  return (
    <section
      aria-labelledby={id}
      className="flex flex-col gap-4 rounded-xl border border-warning-border bg-card p-5"
    >
      <header className="flex flex-col gap-1.5">
        <StateMark state="needs_you" label="Waits for your answer" />
        <h2 id={id} className="text-lg font-semibold">
          {inv.agent.plan ? "Approve its new plan?" : "Approve its plan?"}
        </h2>
        <p className="break-words whitespace-pre-line">
          {allVisible(plan.summary)}
        </p>
        <p className="text-sm text-text-secondary">
          Only these tools will run, and only once you approve. Untick what it
          should leave out.
          {inv.agent.plan ? " This plan replaces the one you approved." : ""}
        </p>
      </header>
      <ol aria-label="Steps of the plan" className="flex flex-col border-t">
        {plan.steps.map((step, i) => (
          <ReviewStep
            key={i}
            n={i + 1}
            step={step}
            kept={!leftOut.has(i + 1)}
            disabled={pending}
            onToggle={() => toggle(i + 1)}
          />
        ))}
      </ol>
      <label className="flex flex-col gap-1.5">
        <span className="text-sm font-medium">
          Anything it should know, or do differently
        </span>
        <Textarea
          rows={2}
          maxLength={4000}
          value={note}
          disabled={pending}
          placeholder="Leave the registries out until you have read the messages."
          onChange={(e) => setNote(e.target.value)}
        />
      </label>
      <div className="flex flex-wrap items-center gap-2">
        <Button
          disabled={pending || kept === 0 || !canRun}
          onClick={() =>
            approve.mutate({
              path,
              body: {
                plan: plan.id,
                leave_out: [...leftOut].sort((a, b) => a - b),
                note: note.trim(),
              },
            })
          }
        >
          {leftOut.size
            ? `Approve ${kept} of ${plan.steps.length} steps`
            : "Approve the plan"}
        </Button>
        <Button
          variant="outline"
          disabled={pending || !note.trim() || !canRun}
          onClick={() =>
            sendBack.mutate({
              path,
              body: { plan: plan.id, note: note.trim() },
            })
          }
        >
          Send it back with your note
        </Button>
        <span className="text-sm text-muted-foreground">
          {kept === 0
            ? "A plan needs a step. To refuse all of it, send it back."
            : !note.trim()
              ? "To send it back, write what it should do differently."
              : null}
        </span>
      </div>
    </section>
  )
}

function ReviewStep({
  n,
  step,
  kept,
  disabled,
  onToggle,
}: {
  n: number
  step: InvestigationPlanStep
  kept: boolean
  disabled: boolean
  onToggle: () => void
}) {
  const id = React.useId()
  const own = step.private ?? []
  // A page the agent read may have put characters in that don't show.
  const targets = listed(step.targets.map(allVisible))
  return (
    <li className="flex gap-3 border-b py-3">
      <input
        id={id}
        type="checkbox"
        className="mt-1 size-4 shrink-0 accent-primary"
        checked={kept}
        disabled={disabled}
        onChange={onToggle}
      />
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <label htmlFor={id} className="break-words">
          <span className="font-medium">
            {n}. {allVisible(step.purpose)}
          </span>{" "}
          <span className="text-text-secondary">with {step.title}</span>
          {kept ? null : <span className="font-medium"> (left out)</span>}
        </label>
        {/* What is approved has to be readable in full, so nothing here is cut. */}
        <p className="text-sm break-words whitespace-pre-wrap text-text-secondary">
          {step.leaves
            ? step.targets.length
              ? `Sends out: ${targets}`
              : "Sends something out, but the plan doesn't say what"
            : step.targets.length
              ? `Stays on this machine: ${targets}`
              : "Stays on this machine"}
        </p>
        {step.outside ? (
          <p className="text-sm text-text-secondary">
            It leaves a trace with a service outside.
          </p>
        ) : null}
        {own.length ? (
          <div className="text-sm">
            <p className="font-medium text-warning">
              Private in this case. Approving lets this tool send it:
            </p>
            <ul>
              {own.map((v) => (
                <li
                  key={`${v.kind} ${v.value} ${v.field}`}
                  className="break-words"
                >
                  {PRIVATE_KIND[v.kind]}:{" "}
                  {v.kind === "evidence"
                    ? "a file that isn't part of this investigation"
                    : allVisible(v.value)}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
      </div>
    </li>
  )
}

const PROGRESS: Record<PlanProgress, string> = {
  used: "bg-success",
  running: "border-[3px] border-primary",
  open: "border-[1.5px] border-input",
}

/** The approved plan beside the run, with what each tool has done so far. */
export function ApprovedPlan({
  plan,
  lookups,
  onChange,
}: {
  plan: InvestigationPlan
  lookups: Lookup[]
  /** Absent when it can't be told anything any more. */
  onChange?: () => void
}) {
  return (
    <section aria-label="Plan you approved" className="flex flex-col gap-3">
      <h2 className="text-base font-semibold">Plan you approved</h2>
      <p className="text-sm break-words whitespace-pre-line text-text-secondary">
        {plan.summary}
      </p>
      <ol className="flex flex-col gap-3.5">
        {plan.steps.map((step, i) => {
          const { state, text } = planProgress(step, lookups)
          return (
            <li key={i} className="flex gap-2.5">
              <span
                aria-hidden="true"
                className={cn(
                  "mt-1 size-3 shrink-0 rounded-full",
                  PROGRESS[state]
                )}
              />
              <div className="flex min-w-0 flex-col gap-0.5">
                <span
                  className={cn(
                    "break-words",
                    state === "running" && "font-semibold"
                  )}
                >
                  {step.purpose}
                </span>
                <span className="text-sm text-muted-foreground">
                  {step.title}: {text.toLowerCase()}
                </span>
              </div>
            </li>
          )
        })}
      </ol>
      {onChange ? (
        <Button variant="outline" className="self-start" onClick={onChange}>
          Change the plan
        </Button>
      ) : null}
    </section>
  )
}
