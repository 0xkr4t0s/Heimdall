import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"

import {
  endSessionMutation,
  getSessionOptions,
  getSessionQueryKey,
  resumeAgentMutation,
  updateSessionBudgetMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { InvestigationView, SessionView } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { cn } from "@/lib/utils"
import { parseCount, parseDollars, sessionBudgetFacts } from "./agent"
import { inputClass, useGeointMutation } from "./parts"

// An investigation that runs as one conversation (AI-012, 13 §4.6) is limited in dollars and
// minutes; the rounds, tool calls and tokens of the other shape don't hold for it.

const MAX_USD = 10_000
const MAX_MINUTES = 100_000

/** What the investigation has used in dollars and minutes; `session` is null while it works in rounds. */
export function useSession(inv: InvestigationView): SessionView | undefined {
  const queryClient = useQueryClient()
  const path = { investigation_id: inv.id }
  const view = useQuery(getSessionOptions({ path }))
  // Each turn is a step of the investigation, which then has new numbers.
  const moved = `${inv.updated_at}:${inv.status}:${String(inv.used.input_tokens)}`
  const id = inv.id
  React.useEffect(() => {
    void queryClient.invalidateQueries({
      queryKey: getSessionQueryKey({ path: { investigation_id: id } }),
    })
  }, [moved, id, queryClient])
  return view.data
}

export function SessionBudgetDialog({
  investigation: inv,
  view,
  canGoOn,
  onClose,
}: {
  investigation: InvestigationView
  view: SessionView
  canGoOn: boolean
  onClose: () => void
}) {
  const queryClient = useQueryClient()
  const path = { investigation_id: inv.id }
  const keep = (data: SessionView) =>
    queryClient.setQueryData(getSessionQueryKey({ path }), data)
  const [typed, setTyped] = React.useState({
    usd: String(view.budget.max_usd),
    minutes: view.budget.max_minutes.toLocaleString("en"),
  })
  const resume = useGeointMutation(inv.id, resumeAgentMutation(), onClose)
  const save = useGeointMutation(inv.id, updateSessionBudgetMutation(), keep)
  const end = useGeointMutation(inv.id, endSessionMutation(), (data) => {
    keep(data)
    onClose()
  })
  const pending = save.isPending || resume.isPending || end.isPending

  const usd = parseDollars(typed.usd)
  const minutes = parseCount(typed.minutes)
  const badUsd = usd === null || usd > MAX_USD
  const badMinutes = minutes === null || minutes > MAX_MINUTES
  // In rounds only the dollars hold, for one that a rule started with an amount (CORE-016).
  const rounds = view.session === null
  const bad = badUsd || (badMinutes && !rounds)
  const submit = (goOn: boolean) => {
    if (bad) return
    save.mutate(
      {
        path,
        body: rounds
          ? { max_usd: usd }
          : { max_usd: usd, max_minutes: minutes },
      },
      { onSuccess: () => (goOn ? resume.mutate({ path }) : onClose()) }
    )
  }
  const [spent, time] = sessionBudgetFacts(view.budget)
  const idle = (inv.agent?.phase ?? "idle") === "idle"
  const open = view.session !== null && view.session.ended_at === null

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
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
              {rounds
                ? "The agent stops and asks when this runs out. A round that has started is finished, so it can end a little over."
                : "The agent stops and asks when one of these runs out. A turn that has started is finished, so it can end a little over."}
            </DialogDescription>
          </DialogHeader>
          <label className="flex flex-col gap-1 text-base font-medium">
            Dollars
            <input
              inputMode="decimal"
              value={typed.usd}
              aria-invalid={badUsd}
              onChange={(e) => setTyped((t) => ({ ...t, usd: e.target.value }))}
              className={cn(inputClass, "font-mono tabular-nums")}
            />
            <span className="text-xs font-normal text-muted-foreground">
              Used so far: {spent.used}
            </span>
          </label>
          {rounds ? null : (
            <label className="flex flex-col gap-1 text-base font-medium">
              Minutes
              <input
                inputMode="numeric"
                value={typed.minutes}
                aria-invalid={badMinutes}
                onChange={(e) =>
                  setTyped((t) => ({ ...t, minutes: e.target.value }))
                }
                className={cn(inputClass, "font-mono tabular-nums")}
              />
              <span className="text-xs font-normal text-muted-foreground">
                Used so far: {time.used}
              </span>
            </label>
          )}
          {bad ? (
            <p role="alert" className="text-base text-destructive">
              {[
                badUsd ? "Dollars: an amount from 0 to 10,000." : null,
                badMinutes && !rounds
                  ? "Minutes: a whole number from 0 to 100,000."
                  : null,
              ]
                .filter(Boolean)
                .join(" ")}
            </p>
          ) : null}
          {idle && open ? (
            <div className="flex items-center justify-between gap-3 border-t pt-3 text-sm text-text-secondary">
              <span>
                If the agent keeps failing, it can start afresh. It then knows
                only the clues and places on record.
              </span>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="shrink-0"
                disabled={pending}
                onClick={() => end.mutate({ path })}
              >
                End conversation
              </Button>
            </div>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            {canGoOn ? (
              <Button
                type="button"
                variant="outline"
                disabled={bad || pending}
                onClick={() => submit(false)}
              >
                Save
              </Button>
            ) : null}
            <Button type="submit" disabled={bad || pending}>
              {canGoOn ? "Save and continue" : "Save"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
