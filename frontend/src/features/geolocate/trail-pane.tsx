import * as React from "react"

import { addFeedbackMutation } from "@/api/gen/@tanstack/react-query.gen"
import type {
  CandidateView,
  ClueView,
  InvestigationView,
  StepView,
} from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { candidateName, clueName, describeStep } from "./model"
import { inputClass, PaneHeader, useGeointMutation } from "./parts"

// The trail pane (13 §11): every step of the investigation, oldest first, and a box for a note
// that the agent reads at its next round. Worked by hand, the trail is the operator's own record.

export function TrailPane({
  investigation,
  steps,
  stepsTotal,
  clues,
  candidates,
  readOnly,
}: {
  investigation: InvestigationView
  steps: StepView[]
  stepsTotal: number
  clues: ClueView[]
  candidates: CandidateView[]
  readOnly: boolean
}) {
  // Newest at the bottom, and in view when it arrives.
  const list = React.useRef<HTMLOListElement>(null)
  const last = steps.at(-1)?.seq
  React.useEffect(() => {
    const el = list.current
    if (el) el.scrollTop = el.scrollHeight
  }, [last])
  const names = {
    clue: (id: string) => {
      const clue = clues.find((c) => c.id === id)
      return clue ? clueName(clue) : "a clue"
    },
    candidate: (id: string) => {
      const c = candidates.find((x) => x.id === id)
      return c ? candidateName(c) : "a candidate"
    },
  }
  const earlier = stepsTotal - steps.length

  return (
    <section aria-label="Trail" className="flex min-h-0 flex-1 flex-col">
      <PaneHeader title="Trail">
        <span className="text-xs text-muted-foreground tabular-nums">
          {stepsTotal} {stepsTotal === 1 ? "step" : "steps"}
        </span>
      </PaneHeader>
      <ol
        ref={list}
        aria-label="Steps"
        className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-3"
      >
        {earlier > 0 ? (
          <li className="text-xs text-muted-foreground">
            {earlier} earlier {earlier === 1 ? "step is" : "steps are"} not
            shown.
          </li>
        ) : null}
        {steps.map((step) => {
          const entry = describeStep(step, names)
          return (
            <li
              key={step.seq}
              className="flex flex-col gap-0.5 rounded-lg border bg-card px-2.5 py-2"
            >
              <div className="flex items-baseline gap-2 text-xs text-muted-foreground">
                <span
                  className={cn(
                    "font-semibold",
                    step.kind === "operator" ? "text-foreground" : "text-ai"
                  )}
                >
                  {entry.actor}
                </span>
                <span className="font-mono tabular-nums">#{step.seq}</span>
                <span className="flex-1" />
                <Time value={step.ts} />
              </div>
              <span className="text-[13.5px]">{entry.title}</span>
              {entry.detail ? (
                <span className="text-[13px] break-words text-text-secondary">
                  {entry.detail}
                </span>
              ) : null}
            </li>
          )
        })}
      </ol>
      <FeedbackBox investigationId={investigation.id} readOnly={readOnly} />
    </section>
  )
}

function FeedbackBox({
  investigationId,
  readOnly,
}: {
  investigationId: string
  readOnly: boolean
}) {
  const [text, setText] = React.useState("")
  const send = useGeointMutation(investigationId, addFeedbackMutation(), () =>
    setText("")
  )
  return (
    <form
      aria-label="Note for the next round"
      className="flex flex-col gap-1.5 border-t bg-card p-3"
      onSubmit={(e) => {
        e.preventDefault()
        if (!text.trim()) return
        send.mutate({
          path: { investigation_id: investigationId },
          body: { text: text.trim() },
        })
      }}
    >
      <label htmlFor="geolocate-feedback" className="text-xs font-medium">
        Note for the next round
      </label>
      <textarea
        id="geolocate-feedback"
        rows={2}
        value={text}
        maxLength={4000}
        disabled={readOnly}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey))
            e.currentTarget.form?.requestSubmit()
        }}
        placeholder="Left-hand traffic, ignore Europe"
        className={cn(inputClass, "h-auto py-1.5")}
      />
      <div className="flex items-center gap-2">
        <Button
          type="submit"
          size="sm"
          variant="outline"
          disabled={readOnly || !text.trim() || send.isPending}
        >
          Add note
        </Button>
        <span className="text-xs text-muted-foreground">
          Kept in the trail. The agent reads it when it next runs.
        </span>
      </div>
    </form>
  )
}
