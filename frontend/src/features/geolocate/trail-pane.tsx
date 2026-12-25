import * as React from "react"

import { addFeedbackMutation } from "@/api/gen/@tanstack/react-query.gen"
import type {
  CandidateView,
  CaseOut,
  ClueView,
  InvestigationView,
  StepView,
  ToolOffer,
} from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { LanguagePrompt } from "@/features/jobs/results/language-prompt"
import { cn } from "@/lib/utils"
import { describeInput, toolName } from "./agent"
import {
  candidateName,
  clueName,
  describeStep,
  evidenceUrl,
  stepEvidence,
  stepRound,
  stepTranscript,
  type TrailNames,
} from "./model"
import { OutsideTools } from "./outside-tools"
import { PrivateCalls } from "./private-calls"
import { inputClass, PaneHeader, useGeointMutation } from "./parts"

// The trail pane (13 §11): the one-time question about outside tools, the question
// about calls that would send something of the case, every step of the
// investigation, oldest first and headed by round, and a box for a note that the agent reads at
// its next round. Worked by hand, the trail is the operator's own record.

export function TrailPane({
  investigation,
  steps,
  stepsTotal,
  clues,
  candidates,
  readOnly,
  kase,
  offers,
  toolTitles,
}: {
  investigation: InvestigationView
  steps: StepView[]
  stepsTotal: number
  clues: ClueView[]
  candidates: CandidateView[]
  readOnly: boolean
  kase: CaseOut | undefined
  offers: ToolOffer[]
  toolTitles: Record<string, string>
}) {
  // Newest at the bottom, and in view when it arrives.
  const list = React.useRef<HTMLOListElement>(null)
  const last = steps.at(-1)?.seq
  React.useEffect(() => {
    const el = list.current
    if (el) el.scrollTop = el.scrollHeight
  }, [last])
  const names: TrailNames = {
    clue: (id: string) => {
      const clue = clues.find((c) => c.id === id)
      return clue ? clueName(clue) : "a clue"
    },
    candidate: (id: string) => {
      const c = candidates.find((x) => x.id === id)
      return c ? candidateName(c) : "a candidate"
    },
    tool: (id: string) => toolName(id, toolTitles),
  }
  const earlier = stepsTotal - steps.length

  return (
    <section aria-label="Trail" className="flex min-h-0 flex-1 flex-col">
      <PaneHeader title="Trail">
        <span className="text-xs text-muted-foreground tabular-nums">
          {stepsTotal} {stepsTotal === 1 ? "step" : "steps"}
        </span>
      </PaneHeader>
      <PrivateCalls investigation={investigation} toolTitles={toolTitles} />
      <OutsideTools
        investigation={investigation}
        kase={kase}
        offers={offers}
        toolTitles={toolTitles}
      />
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
        {steps.map((step, i) => (
          <React.Fragment key={step.id}>
            {startsRound(steps, i) ? (
              <li className="pt-1 text-xs font-semibold text-muted-foreground">
                <h3>Round {stepRound(step)}</h3>
              </li>
            ) : null}
            <TrailStep
              step={step}
              names={names}
              caseId={investigation.case_id}
              readOnly={readOnly}
            />
          </React.Fragment>
        ))}
      </ol>
      <FeedbackBox investigationId={investigation.id} readOnly={readOnly} />
    </section>
  )
}

/** The first step that names a round higher than any before it. */
function startsRound(steps: StepView[], i: number): boolean {
  const round = stepRound(steps[i])
  if (!round) return false
  return !steps.slice(0, i).some((s) => (stepRound(s) ?? 0) >= round)
}

const MAX_SHOWN = 6

function TrailStep({
  step,
  names,
  caseId,
  readOnly,
}: {
  step: StepView
  names: TrailNames
  caseId: string
  readOnly: boolean
}) {
  const entry = describeStep(step, names)
  const evidence = stepEvidence(step)
  const pictures = evidence.filter((e) => e.mime.startsWith("image/"))
  const files = evidence.filter((e) => !e.mime.startsWith("image/"))
  const more =
    Math.max(0, pictures.length - MAX_SHOWN) +
    Math.max(0, files.length - MAX_SHOWN)
  const transcript = readOnly ? null : stepTranscript(step)
  const input =
    step.kind === "tool_call" && step.payload.input
      ? describeInput(step.payload.input as Record<string, unknown>)
      : []
  return (
    <li className="flex flex-col gap-0.5 rounded-lg border bg-card px-2.5 py-2">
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
      <span className={cn("text-sm", entry.failed && "text-destructive")}>
        {entry.title}
      </span>
      {entry.detail ? (
        <span className="text-sm break-words whitespace-pre-line text-text-secondary">
          {entry.detail}
        </span>
      ) : null}
      {input.length ? (
        <span className="text-xs break-words text-muted-foreground">
          {input.join(" · ")}
        </span>
      ) : null}
      {entry.notes?.length ? (
        <ul className="flex flex-col gap-0.5 text-sm text-text-secondary">
          {entry.notes.map((note, i) => (
            <li key={i} className="break-words">
              {note}
            </li>
          ))}
        </ul>
      ) : null}
      {transcript ? (
        <LanguagePrompt data={transcript} caseId={caseId}>
          Once it is done, the agent can use the model too: ask it in a note to
          transcribe the recording again.
        </LanguagePrompt>
      ) : null}
      {evidence.length ? (
        <div className="flex flex-wrap items-center gap-1.5 pt-1">
          {pictures.slice(0, MAX_SHOWN).map((e) => (
            <EvidenceUsed key={e.sha256} caseId={caseId} sha256={e.sha256}>
              <img
                src={evidenceUrl(e.sha256, caseId)}
                alt={e.name ?? `Evidence ${e.sha256.slice(0, 8)}`}
                loading="lazy"
                className="size-14 rounded-md border bg-media object-cover"
              />
            </EvidenceUsed>
          ))}
          {files.slice(0, MAX_SHOWN).map((e) => (
            <EvidenceUsed key={e.sha256} caseId={caseId} sha256={e.sha256}>
              {e.name ?? e.sha256.slice(0, 8)}
            </EvidenceUsed>
          ))}
          {more > 0 ? (
            <span className="text-xs text-muted-foreground">
              and {more} more
            </span>
          ) : null}
        </div>
      ) : null}
    </li>
  )
}

function EvidenceUsed({
  caseId,
  sha256,
  children,
}: {
  caseId: string
  sha256: string
  children: React.ReactNode
}) {
  return (
    <EvidenceLink
      caseId={caseId}
      sha256={sha256}
      title={`Evidence ${sha256}`}
      className="rounded-sm font-mono text-xs text-accent-foreground hover:underline"
    >
      {children}
    </EvidenceLink>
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
