import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import {
  FileTextIcon,
  ListIcon,
  Share2Icon,
  StickyNoteIcon,
} from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  deleteQuestionMutation,
  getQuestionQueryKey,
  stopQuestionMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  QuestionAnswer,
  QuestionOut,
  QuestionSentence,
} from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { AiMark } from "@/components/state-mark"
import { Time } from "@/components/time"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { errorText } from "@/features/explore/queries"
import { cn } from "@/lib/utils"
import { QuestionForm } from "./ask-box"
import { citeName, costText, originText, standText } from "./model"
import { QuestionLink } from "./questions-page"
import { StepCard, stepId } from "./step-card"
import {
  useAsk,
  useChangeStep,
  useFollowUp,
  useOpenQuestion,
  useQuestion,
  useRefreshLists,
} from "./use-questions"

const section = "flex flex-col gap-3.5 rounded-xl border bg-card px-6 py-5"
const link = "text-accent-foreground hover:underline"

// AI-015: one question with its answer, what each sentence rests on, and under it every search that
// was made for it. Nothing here changes a question: a changed step makes a new one, which opens.
export function QuestionPage({
  questionId,
  caseId,
}: {
  questionId: string
  /** The case it is looked at from. */
  caseId?: string
}) {
  const question = useQuestion(questionId)
  // An error while it is asked for again leaves what is known on the page.
  if (question.data)
    return (
      <Question key={questionId} question={question.data} caseId={caseId} />
    )
  if (question.isError)
    return (
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>Question not available</EmptyTitle>
          <EmptyDescription>{errorMessage(question.error)}</EmptyDescription>
        </EmptyHeader>
        <AllQuestions caseId={caseId} />
      </Empty>
    )
  return <Skeleton className="h-64" />
}

function AllQuestions({ caseId }: { caseId?: string }) {
  return caseId ? (
    <Link to="/cases/$caseId/ask" params={{ caseId }} className={link}>
      All questions
    </Link>
  ) : (
    <Link to="/ask" className={link}>
      All questions
    </Link>
  )
}

function Question({
  question: q,
  caseId,
}: {
  question: QuestionOut
  caseId?: string
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const refreshLists = useRefreshLists()
  const open = useOpenQuestion()
  const [opened, setOpened] = React.useState<ReadonlySet<number>>(new Set())
  const [deleting, setDeleting] = React.useState(false)
  const running = !q.ended_at
  const refresh = () => {
    refreshLists()
    return queryClient.invalidateQueries({
      queryKey: getQuestionQueryKey({ path: { question_id: q.id } }),
    })
  }
  const go = ({ id }: { id: string }) => void open(id, caseId)
  const stop = useMutation({
    ...stopQuestionMutation(),
    onSuccess: refresh,
    onError: (e) => toast.error(errorMessage(e)),
  })
  const remove = useMutation({
    ...deleteQuestionMutation(),
    onSuccess: () => {
      refreshLists()
      const next = q.line.filter((l) => l.id !== q.id).at(-1)
      if (next) go(next)
      else
        void (caseId
          ? navigate({ to: "/cases/$caseId/ask", params: { caseId } })
          : navigate({ to: "/ask" }))
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const further = useFollowUp()
  const again = useAsk()
  const change = useChangeStep()
  const path = { question_id: q.id }
  const cost = costText(q.cost)

  const showStep = (seq: number) => {
    setOpened((all) => new Set([...all, seq]))
    const card = document.getElementById(stepId(seq))
    card?.scrollIntoView({ block: "center" })
    card?.querySelector("button")?.focus({ preventScroll: true })
  }

  return (
    <div className="flex max-w-[1000px] flex-col gap-5">
      <div className="text-sm">
        <AllQuestions caseId={caseId} />
      </div>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex min-w-0 flex-[1_1_400px] flex-col gap-1">
          <h2 className="text-xl font-semibold break-words whitespace-pre-wrap">
            {q.text}
          </h2>
          <p className="text-sm text-muted-foreground">
            {q.everywhere
              ? "Asked of every case"
              : `Asked of ${q.cases.map((c) => c.title).join(", ") || "a deleted case"}`}
            {", "}
            <Time value={q.created_at} />
            {cost ? `. Cost ${cost}` : ""}
          </p>
        </div>
        <div className="flex gap-2">
          {running ? (
            <Button
              variant="outline"
              size="sm"
              disabled={stop.isPending}
              onClick={() => stop.mutate({ path })}
            >
              Stop
            </Button>
          ) : null}
          <Button variant="outline" size="sm" onClick={() => setDeleting(true)}>
            Delete
          </Button>
        </div>
      </div>
      {q.line.length > 1 ? <Line question={q} caseId={caseId} /> : null}
      {q.left_out.length ? (
        <p className="rounded-lg border bg-muted px-4 py-2.5 text-text-secondary">
          Left out, because of their AI choice:{" "}
          {q.left_out
            .map(
              (c) =>
                `${c.title} (${c.policy === "disabled" ? "no AI" : "local model only"})`
            )
            .join(", ")}
          . The answer says nothing about{" "}
          {q.left_out.length === 1 ? "it" : "them"}.
        </p>
      ) : null}
      <section className={section} aria-labelledby="answer">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 id="answer" className="text-lg font-semibold">
            Answer
          </h3>
          {q.answer ? <AiMark model={q.model} /> : null}
        </div>
        <p role="status" className={running ? undefined : "sr-only"}>
          {running ? (
            <span className="flex items-center gap-2 text-text-secondary">
              <Spinner />
              {q.status === "queued"
                ? "Waiting for its turn…"
                : q.steps.length
                  ? `Searching, step ${q.steps.length}…`
                  : "Reading the question…"}
            </span>
          ) : (
            standText(q)
          )}
        </p>
        {q.answer ? (
          <Answer answer={q.answer} onStep={showStep} />
        ) : running ? null : (
          <NoAnswer
            question={q}
            pending={again.isPending}
            error={again.error}
            onAgain={() =>
              again.mutate(
                {
                  body: {
                    question: q.text,
                    ...(q.everywhere
                      ? {}
                      : { case_ids: q.cases.map((c) => c.id) }),
                  },
                },
                { onSuccess: go }
              )
            }
          />
        )}
      </section>
      {q.steps.length ? (
        <section aria-labelledby="steps" className="flex flex-col gap-3">
          <div className="flex flex-col gap-0.5">
            <h3 id="steps" className="text-lg font-semibold">
              How it was looked up
            </h3>
            <p className="text-muted-foreground">
              Every search, in order. Change one or run it again, and what came
              after it is asked anew. This answer stays as it is.
            </p>
          </div>
          <ol className="flex flex-col gap-2">
            {q.steps.map((step) => (
              <StepCard
                key={step.seq}
                step={step}
                question={q}
                open={opened.has(step.seq)}
                onOpenChange={(on) =>
                  setOpened((all) => {
                    const next = new Set(all)
                    if (on) next.add(step.seq)
                    else next.delete(step.seq)
                    return next
                  })
                }
                busy={change.isPending}
                error={
                  change.variables?.path.seq === step.seq ? change.error : null
                }
                onRun={(input) =>
                  change.mutate(
                    {
                      path: { ...path, seq: step.seq },
                      body: input ? { input } : {},
                    },
                    { onSuccess: go }
                  )
                }
              />
            ))}
          </ol>
        </section>
      ) : null}
      {q.status === "done" ? (
        <QuestionForm
          label="Ask further"
          placeholder="And where was it last seen?"
          action="Ask"
          pending={further.isPending}
          error={further.error}
          onAsk={(text) =>
            further.mutate(
              { path, body: { question: text } },
              { onSuccess: go }
            )
          }
        >
          <p className="text-sm text-muted-foreground">
            It goes on from this answer and knows what was found.
          </p>
        </QuestionForm>
      ) : null}
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title="Delete this question?"
        description="Its answer, its searches and what the model was shown go with it. Questions made from it stay."
        confirmLabel="Delete question"
        pending={remove.isPending}
        onConfirm={() => {
          setDeleting(false)
          remove.mutate({ path })
        }}
      />
    </div>
  )
}

/** The questions that hang together: the first, those from a changed step, and further ones. */
function Line({
  question,
  caseId,
}: {
  question: QuestionOut
  caseId?: string
}) {
  return (
    <nav
      aria-label="Versions and further questions"
      className="overflow-hidden rounded-xl border bg-card"
    >
      <ol className="divide-y">
        {question.line.map((l, n) => {
          const here = l.id === question.id
          return (
            <li
              key={l.id}
              aria-current={here ? "true" : undefined}
              className={cn(
                "flex flex-wrap items-baseline gap-x-3 px-4 py-2",
                here && "bg-selection shadow-[inset_3px_0_0_var(--primary)]"
              )}
            >
              <span className="text-sm text-muted-foreground tabular-nums">
                {n + 1}
              </span>
              <span
                className="min-w-0 flex-[1_1_240px] truncate"
                title={l.text}
              >
                {here ? (
                  <span className="font-semibold">{l.text}</span>
                ) : (
                  <QuestionLink question={l} caseId={caseId} className={link}>
                    {l.text}
                  </QuestionLink>
                )}
              </span>
              <span className="text-sm text-muted-foreground">
                {`${originText(l) ?? "First asked"} · ${standText(l)}`}
              </span>
            </li>
          )
        })}
      </ol>
    </nav>
  )
}

function Answer({
  answer,
  onStep,
}: {
  answer: QuestionAnswer
  onStep: (seq: number) => void
}) {
  const { status, sentences, missing, dropped } = answer
  return (
    <div className="flex flex-col gap-3.5">
      {status === "answered" ? null : (
        <p className="font-semibold">
          {status === "not_held"
            ? "The cases don't hold an answer."
            : "The cases hold only part of the answer."}
        </p>
      )}
      {sentences.map((s, n) => (
        <div key={n} className="flex max-w-[76ch] flex-col gap-1.5">
          <p className="break-words whitespace-pre-wrap">{s.text}</p>
          <Cites cites={s.cites} onStep={onStep} />
        </div>
      ))}
      {missing ? (
        <div className="max-w-[76ch] border-t pt-3">
          <p className="text-sm font-semibold">What is missing</p>
          <p className="break-words whitespace-pre-wrap text-text-secondary">
            {missing}
          </p>
        </div>
      ) : null}
      {dropped ? (
        <p className="text-sm text-muted-foreground">
          {dropped === 1
            ? "One sentence was taken out, because nothing that was found stood behind it."
            : `${dropped} sentences were taken out, because nothing that was found stood behind them.`}
        </p>
      ) : null}
      {sentences.length ? (
        <p className="text-sm text-muted-foreground">
          Every source was found by a search below. Whether a sentence says what
          its source says is yours to check.
        </p>
      ) : null}
    </div>
  )
}

/** What a sentence rests on, each one click away. */
function Cites({
  cites,
  onStep,
}: {
  cites: QuestionSentence["cites"]
  onStep: (seq: number) => void
}) {
  const chip = cn(
    buttonVariants({ variant: "outline", size: "xs" }),
    "max-w-[36ch]"
  )
  return (
    <ul aria-label="Rests on" className="flex flex-wrap gap-1.5">
      {cites.map((cite) => {
        switch (cite.kind) {
          case "entity":
            return (
              <li key={`e${cite.id}`}>
                <Link
                  to="/entities/$entityId"
                  params={{ entityId: cite.id }}
                  className={chip}
                >
                  <Share2Icon />
                  <span className="truncate">{citeName(cite)}</span>
                </Link>
              </li>
            )
          case "evidence":
            return (
              <li key={`f${cite.sha256}`}>
                <EvidenceLink
                  caseId={cite.case_id}
                  sha256={cite.sha256}
                  className={chip}
                >
                  <FileTextIcon />
                  <span className="truncate">{citeName(cite)}</span>
                </EvidenceLink>
              </li>
            )
          case "note":
            return (
              <li key={`n${cite.id}`}>
                <Link
                  to="/cases/$caseId/notes"
                  params={{ caseId: cite.case_id }}
                  className={chip}
                >
                  <StickyNoteIcon />A note
                </Link>
              </li>
            )
          case "step":
            return (
              <li key={`s${cite.seq}`}>
                <button
                  type="button"
                  className={chip}
                  onClick={() => onStep(cite.seq)}
                >
                  <ListIcon />
                  Step {cite.seq}
                </button>
              </li>
            )
        }
      })}
    </ul>
  )
}

/** What the operator can do about a question that ended without an answer. */
function NoAnswer({
  question: q,
  pending,
  error,
  onAgain,
}: {
  question: QuestionOut
  pending: boolean
  error: unknown
  onAgain: () => void
}) {
  const stopped = q.status === "stopped"
  const settings =
    q.error_class === "NotConfigured" || q.error_class === "SpendCapReached"
  return (
    <div className="flex flex-col items-start gap-3">
      <p className={stopped ? "text-text-secondary" : "text-destructive"}>
        {stopped
          ? "It was stopped before it had an answer."
          : `There is no answer: ${ending(q.error ?? "something went wrong")}`}
      </p>
      <div className="flex flex-wrap gap-2">
        <Button size="sm" disabled={pending} onClick={onAgain}>
          {pending ? <Spinner /> : null}
          Ask it again
        </Button>
        {settings ? (
          <Link
            to="/settings"
            className={buttonVariants({ variant: "outline", size: "sm" })}
          >
            Open Settings
          </Link>
        ) : null}
      </div>
      {error ? (
        <p role="alert" className="text-destructive">
          {errorText(error)}
        </p>
      ) : null}
    </div>
  )
}

const ending = (text: string) => (/[.!?]$/.test(text) ? text : `${text}.`)
