import type * as React from "react"

import type { QuestionOut, QuestionStep } from "@/api/gen/types.gen"
import { Button, buttonVariants } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import type { ConnectionsSearch } from "@/features/connections/model"
import type { ExploreSearch } from "@/features/explore/model"
import { errorText } from "@/features/explore/queries"
import {
  connectionsSearch,
  explorerSearch,
  fromConnections,
  fromExplorer,
  hiddenThere,
  namesSaved,
  readStep,
  sameConnections,
  sameSearch,
  type Json,
} from "./model"
import { QuestionLink } from "./questions-page"
import { useChangeStep, useOpenQuestion, useQuestion } from "./use-questions"

/** What the screen makes of a step: its new input, or why there is none. */
type Made = { input: Json } | { why: string }

/** Over the Explorer, when it was opened from a step of a question. */
export function ExplorerStepBar({
  step,
  search,
  caseId,
}: {
  step: string
  search: ExploreSearch
  caseId?: string
}) {
  return (
    <StepBar
      step={step}
      caseId={caseId}
      make={(of, question) => {
        const opened = explorerSearch(of, question)
        if (!opened) return { why: "This step doesn't open here." }
        if (sameSearch(opened, search))
          return { why: "Change the filters below first." }
        return { input: fromExplorer(of, question, search) }
      }}
    />
  )
}

/** The same over the Connections screen. */
export function ConnectionsStepBar({
  step,
  search,
  caseId,
}: {
  step: string
  search: ConnectionsSearch
  caseId?: string
}) {
  return (
    <StepBar
      step={step}
      caseId={caseId}
      note={(of) =>
        hiddenThere(of)
          ? "The step also goes round a set of entities, which this screen doesn't show."
          : null
      }
      make={(of, question) => {
        const opened = connectionsSearch(of, question)
        if (!opened) return { why: "This step doesn't open here." }
        if (sameConnections(opened, search))
          return { why: "Change the ends or the limits below first." }
        const input = fromConnections(of, question, search)
        return input
          ? { input }
          : { why: "Choose what it should be connected to." }
      }}
    />
  )
}

function StepBar({
  step: param,
  caseId,
  make,
  note,
}: {
  step: string
  caseId?: string
  make: (step: QuestionStep, question: QuestionOut) => Made
  note?: (step: QuestionStep) => string | null
}) {
  const ref = readStep(param)
  const question = useQuestion(ref?.questionId ?? "", ref !== null)
  const change = useChangeStep()
  const open = useOpenQuestion()
  if (!ref) return null
  const step = question.data?.steps.find((s) => s.seq === ref.seq)
  if (question.isPending) return null
  if (!question.data || !step)
    return (
      <Bar>
        <p>The question this search was opened from is gone.</p>
      </Bar>
    )
  const made: Made = !question.data.ended_at
    ? { why: "The question is still being answered." }
    : make(step, question.data)
  const input =
    "input" in made && !namesSaved(made.input) ? made.input : undefined
  const why =
    "why" in made
      ? made.why
      : input
        ? null
        : "A question can't use a saved set. Put its filters here instead."
  return (
    <Bar>
      <div className="flex min-w-0 flex-[1_1_360px] flex-col">
        <p className="font-semibold break-words">
          Step {ref.seq} of “{question.data.text}”
        </p>
        <p className="text-text-secondary">
          {why ??
            "What came after this step is asked anew. The old answer stays."}
          {note?.(step) ? ` ${note(step)}` : ""}
        </p>
        {change.error ? (
          <p role="alert" className="text-destructive">
            {errorText(change.error)}
          </p>
        ) : null}
      </div>
      <Button
        size="sm"
        disabled={!input || change.isPending}
        onClick={() => {
          if (input)
            change.mutate(
              {
                path: { question_id: ref.questionId, seq: ref.seq },
                body: { input },
              },
              { onSuccess: ({ id }) => void open(id, caseId) }
            )
        }}
      >
        {change.isPending ? <Spinner /> : null}
        Answer with this search
      </Button>
      <QuestionLink
        question={{ id: ref.questionId }}
        caseId={caseId}
        className={buttonVariants({ variant: "outline", size: "sm" })}
      >
        Back to the question
      </QuestionLink>
    </Bar>
  )
}

const Bar = ({ children }: { children: React.ReactNode }) => (
  <section
    aria-label="Step of a question"
    className="mb-5 flex flex-wrap items-center gap-3 rounded-xl border bg-accent px-5 py-3"
  >
    {children}
  </section>
)
