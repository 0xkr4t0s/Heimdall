import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  cancelAgentMutation,
  getCaseAiUsageOptions,
  getCaseAiUsageQueryKey,
  getCaseQueryKey,
  nextRoundMutation,
  pauseAgentMutation,
  resumeAgentMutation,
  runAgentMutation,
  updateCaseMutation,
  updateInvestigationMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { Budget, CaseOut, InvestigationView } from "@/api/gen/types.gen"
import { Segmented } from "@/components/segmented"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { usedAgainstCap } from "@/features/case-ai/ai-usage"
import { useHostedName } from "@/hooks/use-hosted-name"
import { cn } from "@/lib/utils"
import {
  agentControls,
  agentLine,
  BUDGET_FIELDS,
  FINAL_STATUS,
  parseCount,
  sessionBudgetFacts,
  type AgentAction,
  type BudgetKey,
} from "./agent"
import { budgetLine, type WaitReason } from "./model"
import { inputClass, useGeointMutation } from "./parts"
import { SessionBudgetDialog, useSession } from "./session-budget"

// The agent's controls (UI-006, GEO-011; 13 §11): the mode, what the operator may do next, why the
// agent waits, what the investigation may use and has used, and which AI may see the case.

type Mode = "autopilot" | "step"
type LlmPolicy = CaseOut["llm_policy"]

const MODES: { value: Mode; label: string }[] = [
  { value: "autopilot", label: "Autopilot" },
  { value: "step", label: "Step" },
]

const POLICIES: { value: LlmPolicy; label?: string }[] = [
  { value: "hosted" },
  { value: "local_only", label: "Local model only" },
  { value: "disabled", label: "Off" },
]

const ACTION_LABEL: Record<AgentAction, string> = {
  run: "Run",
  next: "Next round",
  pause: "Pause",
  resume: "Continue",
  cancel: "Stop",
}

const LINE_TONE = {
  neutral: "text-text-secondary",
  ai: "text-ai",
  warning: "text-warning",
}

export function AgentBar({
  investigation: inv,
  kase,
  toolTitles,
}: {
  investigation: InvestigationView
  kase: CaseOut | undefined
  toolTitles: Record<string, string>
}) {
  const [editing, setEditing] = React.useState(false)
  const path = { investigation_id: inv.id }
  const run = useGeointMutation(inv.id, runAgentMutation())
  const next = useGeointMutation(inv.id, nextRoundMutation())
  const pause = useGeointMutation(inv.id, pauseAgentMutation())
  const resume = useGeointMutation(inv.id, resumeAgentMutation())
  const cancel = useGeointMutation(inv.id, cancelAgentMutation())
  const update = useGeointMutation(inv.id, updateInvestigationMutation())
  const act = { run, next, pause, resume, cancel }
  const pending = Object.values(act).some((m) => m.isPending)

  const final = FINAL_STATUS.has(inv.status)
  const aiOff = kase?.llm_policy === "disabled"
  const { actions } = agentControls(inv)
  const line = agentLine(inv, toolTitles)
  const spending = useSession(inv)
  const session = spending?.session ? spending : undefined
  const stopped = inv.agent?.wait?.reason as WaitReason | undefined
  // Rounds have limits of their own, but one a rule started stops at its dollars too (CORE-016).
  const inDollars = session ?? (stopped === "budget.usd" ? spending : undefined)
  const canGoOn = actions.includes("resume") && !aiOff
  const starts = (a: AgentAction) => a !== "pause" && a !== "cancel"

  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b bg-card px-4 py-2">
      {final ? null : (
        <div
          role="group"
          aria-label="Agent"
          className="flex flex-wrap items-center gap-2"
        >
          <Segmented
            label="Mode"
            value={inv.mode as Mode}
            options={MODES}
            onChange={(mode) => {
              if (mode !== inv.mode) update.mutate({ path, body: { mode } })
            }}
          />
          {actions.map((a, i) => (
            <Button
              key={a}
              size="sm"
              variant={i === 0 && starts(a) ? "default" : "outline"}
              disabled={pending || (aiOff && starts(a))}
              onClick={() => act[a].mutate({ path })}
            >
              {ACTION_LABEL[a]}
            </Button>
          ))}
        </div>
      )}
      <p
        role="status"
        className={cn(
          "min-w-40 flex-1 text-sm",
          LINE_TONE[line?.tone ?? "neutral"]
        )}
      >
        {aiOff && !final
          ? "AI is off for this case, so the agent can't run."
          : line?.text}
        {line?.budget && !aiOff ? (
          <Button
            size="xs"
            variant="outline"
            className="ml-2"
            onClick={() => setEditing(true)}
          >
            Raise the budget
          </Button>
        ) : null}
      </p>
      <dl
        aria-label="Investigation settings"
        className="flex flex-wrap items-end gap-x-5 gap-y-1 text-xs"
      >
        {final ? (
          <Fact
            term="Mode"
            value={MODES.find((m) => m.value === inv.mode)?.label ?? inv.mode}
          />
        ) : null}
        {session
          ? sessionBudgetFacts(session.budget).map((f) => (
              <Fact key={f.name} term={f.name} value={f.line} />
            ))
          : BUDGET_FIELDS.map((f) => (
              <Fact
                key={f.key}
                term={f.name}
                value={budgetLine(inv.used[f.used], inv.budget[f.key])}
              />
            ))}
        <CaseSpend investigation={inv} />
        <PolicyFact kase={kase} />
      </dl>
      {final ? null : (
        <Button size="sm" variant="outline" onClick={() => setEditing(true)}>
          Edit budget
        </Button>
      )}
      {editing && inDollars ? (
        <SessionBudgetDialog
          investigation={inv}
          view={inDollars}
          canGoOn={canGoOn}
          onClose={() => setEditing(false)}
        />
      ) : editing ? (
        <BudgetDialog
          investigation={inv}
          canGoOn={canGoOn}
          onClose={() => setEditing(false)}
        />
      ) : null}
    </div>
  )
}

function Fact({ term, value }: { term: string; value: React.ReactNode }) {
  return (
    <div className="flex flex-col">
      <dt className="text-muted-foreground">{term}</dt>
      <dd className="font-medium tabular-nums">{value}</dd>
    </div>
  )
}

/** AI-011: what the whole case has spent; the investigation's own share is its input tokens. */
function CaseSpend({
  investigation: inv,
}: {
  investigation: InvestigationView
}) {
  const queryClient = useQueryClient()
  const caseId = inv.case_id
  const usage = useQuery(getCaseAiUsageOptions({ path: { case_id: caseId } }))
  const spent = `${String(inv.used.input_tokens)}:${inv.status}`
  React.useEffect(() => {
    void queryClient.invalidateQueries({
      queryKey: getCaseAiUsageQueryKey({ path: { case_id: caseId } }),
    })
  }, [spent, caseId, queryClient])
  if (!usage.data) return null
  const { text } = usedAgainstCap(usage.data.case, usage.data.limits, "case")
  return (
    <Fact
      term="AI use, whole case"
      value={
        <>
          {text}
          {usage.data.blocked ? (
            <span role="alert" className="block text-destructive">
              Stopped: {usage.data.blocked}
            </span>
          ) : null}
        </>
      }
    />
  )
}

/** AI-006: the policy belongs to the case, so a change here holds for all of its AI tasks. */
function PolicyFact({ kase }: { kase: CaseOut | undefined }) {
  const queryClient = useQueryClient()
  const hostedName = useHostedName()
  const save = useMutation({
    ...updateCaseMutation(),
    onSuccess: (c) =>
      queryClient.setQueryData(getCaseQueryKey({ path: { case_id: c.id } }), c),
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <div className="flex flex-col">
      <dt className="text-muted-foreground">
        <label htmlFor="geolocate-ai-policy">AI for this case</label>
      </dt>
      <dd>
        <select
          id="geolocate-ai-policy"
          value={kase?.llm_policy ?? "hosted"}
          disabled={!kase || save.isPending}
          onChange={(e) =>
            kase &&
            save.mutate({
              path: { case_id: kase.id },
              body: { llm_policy: e.target.value as LlmPolicy },
            })
          }
          className={cn(inputClass, "h-7 w-auto px-1 text-xs font-medium")}
        >
          {POLICIES.map((p) => (
            <option key={p.value} value={p.value}>
              {p.label ?? hostedName}
            </option>
          ))}
        </select>
      </dd>
    </div>
  )
}

export function BudgetDialog({
  investigation: inv,
  canGoOn,
  onClose,
}: {
  investigation: InvestigationView
  canGoOn: boolean
  onClose: () => void
}) {
  const [typed, setTyped] = React.useState<Record<BudgetKey, string>>(() => {
    const now = (key: BudgetKey) =>
      typeof inv.budget[key] === "number"
        ? inv.budget[key].toLocaleString("en")
        : ""
    return {
      max_rounds: now("max_rounds"),
      max_tool_calls: now("max_tool_calls"),
      max_input_tokens: now("max_input_tokens"),
    }
  })
  const path = { investigation_id: inv.id }
  const resume = useGeointMutation(inv.id, resumeAgentMutation(), onClose)
  const save = useGeointMutation(inv.id, updateInvestigationMutation())
  const values = BUDGET_FIELDS.map((f) => {
    const n = parseCount(typed[f.key])
    return { ...f, value: n !== null && n >= f.min && n <= f.max ? n : null }
  })
  const bad = values.filter((v) => v.value === null)
  const submit = (goOn: boolean) => {
    if (bad.length) return
    const budget = Object.fromEntries(
      values.map((v) => [v.key, v.value])
    ) as Budget
    save.mutate(
      { path, body: { budget } },
      { onSuccess: () => (goOn ? resume.mutate({ path }) : onClose()) }
    )
  }
  const pending = save.isPending || resume.isPending

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <form
          aria-label="Budget"
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault()
            submit(canGoOn)
          }}
        >
          <DialogHeader>
            <DialogTitle>Budget for this investigation</DialogTitle>
            <DialogDescription>
              The agent stops and asks when one of these runs out. They count
              everything since the investigation was opened.
            </DialogDescription>
          </DialogHeader>
          {values.map((v) => (
            <label
              key={v.key}
              className="flex flex-col gap-1 text-base font-medium"
            >
              {v.name}
              <input
                inputMode="numeric"
                value={typed[v.key]}
                aria-invalid={v.value === null}
                onChange={(e) =>
                  setTyped((t) => ({ ...t, [v.key]: e.target.value }))
                }
                className={cn(inputClass, "font-mono tabular-nums")}
              />
              <span className="text-xs font-normal text-muted-foreground">
                Used so far: {budgetLine(inv.used[v.used], null)}
              </span>
            </label>
          ))}
          {bad.length ? (
            <p role="alert" className="text-base text-destructive">
              {bad
                .map(
                  (v) =>
                    `${v.name}: a whole number from ${v.min.toLocaleString("en")} to ${v.max.toLocaleString("en")}.`
                )
                .join(" ")}
            </p>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            {canGoOn ? (
              <Button
                type="button"
                variant="outline"
                disabled={bad.length > 0 || pending}
                onClick={() => submit(false)}
              >
                Save
              </Button>
            ) : null}
            <Button type="submit" disabled={bad.length > 0 || pending}>
              {canGoOn ? "Save and continue" : "Save"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
