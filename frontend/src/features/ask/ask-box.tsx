import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"

import { getCaseOptions } from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { errorText } from "@/features/explore/queries"
import { useHostedName } from "@/hooks/use-hosted-name"
import { cn } from "@/lib/utils"
import { MAX_QUESTION } from "./model"
import { useAsk, useOpenQuestion } from "./use-questions"

/** One line to write a question in, which grows with it. Enter asks, Shift+Enter starts a line. */
export function QuestionForm({
  label,
  placeholder,
  action,
  pending,
  error,
  disabled,
  compact,
  beside,
  other,
  children,
  onAsk,
}: {
  label: string
  placeholder?: string
  action: string
  pending: boolean
  error: unknown
  disabled?: boolean
  /** One row, for a screen that needs its height. */
  compact?: boolean
  /** After the button. */
  beside?: React.ReactNode
  /** A second thing to do with what is written, also when nothing is. */
  other?: { label: string; onUse: (text: string) => void }
  /** Under the line: what asking does. */
  children?: React.ReactNode
  onAsk: (question: string) => void
}) {
  const id = React.useId()
  const [text, setText] = React.useState("")
  const question = text.trim()
  const blocked = disabled || pending || !question
  return (
    <form
      className={cn(
        "flex flex-col gap-2",
        compact ? "mb-5" : "rounded-xl border bg-card px-5 py-4"
      )}
      onSubmit={(e) => {
        e.preventDefault()
        if (!blocked) onAsk(question)
      }}
    >
      <label
        htmlFor={id}
        className={compact ? "sr-only" : "text-lg font-semibold"}
      >
        {label}
      </label>
      <div className="flex flex-wrap items-end gap-2">
        <Textarea
          id={id}
          rows={1}
          maxLength={MAX_QUESTION}
          placeholder={placeholder}
          className="min-h-9 min-w-[16rem] flex-1 resize-none bg-card"
          value={text}
          disabled={disabled}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            // While a word is being composed, Enter picks it.
            if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing)
              return
            e.preventDefault()
            e.currentTarget.form?.requestSubmit()
          }}
        />
        <Button type="submit" className="h-9" disabled={blocked}>
          {pending ? <Spinner /> : null}
          {action}
        </Button>
        {other ? (
          <Button
            type="button"
            variant="outline"
            className="h-9"
            disabled={disabled || pending}
            onClick={() => other.onUse(question)}
          >
            {other.label}
          </Button>
        ) : null}
        {beside}
      </div>
      {error ? (
        <p role="alert" className="text-destructive">
          {errorText(error)}
        </p>
      ) : null}
      {children}
    </form>
  )
}

// AI-015: the question box, of one case or of all of them. It stands on the case's overview, over
// the Explorer and on the questions' own page.
export function AskBox({
  caseId,
  showEarlier = true,
  compact = false,
}: {
  caseId?: string
  /** A link to the questions asked before. */
  showEarlier?: boolean
  compact?: boolean
}) {
  const kase = useQuery({
    ...getCaseOptions({ path: { case_id: caseId ?? "" } }),
    enabled: caseId !== undefined,
  })
  const model = useHostedName()
  const ask = useAsk()
  const open = useOpenQuestion()
  const navigate = useNavigate()
  const policy = caseId ? kase.data?.llm_policy : "hosted"
  const closed = policy === "local_only" || policy === "disabled"
  // Inside a sentence, colour alone doesn't tell a link.
  const look = cn(
    "text-accent-foreground",
    compact ? "hover:underline" : "underline underline-offset-2"
  )
  const earlier = caseId ? (
    <Link to="/cases/$caseId/ask" params={{ caseId }} className={look}>
      Earlier questions
    </Link>
  ) : (
    <Link to="/ask" className={look}>
      Earlier questions
    </Link>
  )
  return (
    <QuestionForm
      label={caseId ? "Ask this case" : "Ask every case"}
      compact={compact}
      placeholder={
        compact
          ? `Ask ${caseId ? "this case" : "every case"} in your own words`
          : "Who owns the boat that Anna was on?"
      }
      action="Ask"
      pending={ask.isPending}
      error={ask.error}
      disabled={closed}
      beside={
        compact && showEarlier ? (
          <span className="flex h-9 items-center px-1">{earlier}</span>
        ) : null
      }
      other={
        // It starts nothing: the form it opens says what an investigation is and costs.
        caseId
          ? {
              label: "Investigate…",
              onUse: (goal) =>
                void navigate({
                  to: "/cases/$caseId/investigations",
                  params: { caseId },
                  search: goal ? { goal } : {},
                }),
            }
          : undefined
      }
      onAsk={(question) =>
        ask.mutate(
          { body: { question, ...(caseId ? { case_ids: [caseId] } : {}) } },
          { onSuccess: ({ id }) => void open(id, caseId) }
        )
      }
    >
      {compact && !closed ? null : (
        <p className="text-sm text-muted-foreground">
          {closed ? (
            <>
              {policy === "disabled"
                ? "AI is off for this case, so it can't be asked."
                : "This case is only for the local model, which can't search, so it can't be asked."}{" "}
              <Link
                to="/cases/$caseId"
                params={{ caseId: caseId ?? "" }}
                className="text-accent-foreground underline underline-offset-2"
              >
                Change it on the overview
              </Link>
              .
            </>
          ) : (
            `${model} searches ${caseId ? "it" : "them"} and shows every search it made. What it reads is sent there and costs money.`
          )}
          {showEarlier && !compact ? <> {earlier}</> : null}
        </p>
      )}
    </QuestionForm>
  )
}
