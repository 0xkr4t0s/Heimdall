import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import type { QuestionListed } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { AskBox } from "./ask-box"
import { originText, standText } from "./model"
import { useQuestions } from "./use-questions"

// AI-015: the questions asked of a case, or of any, and the box for the next.
export function QuestionsPage({ caseId }: { caseId?: string }) {
  const questions = useQuestions(caseId)
  return (
    <div className="flex max-w-[1000px] flex-col gap-5">
      <AskBox key={caseId} caseId={caseId} showEarlier={false} />
      {questions.isPending ? (
        <Skeleton className="h-40" />
      ) : questions.isError ? (
        <p className="text-destructive">
          Couldn't load the questions: {errorMessage(questions.error)}
        </p>
      ) : questions.data.items.length ? (
        <section
          aria-label="Earlier questions"
          className="overflow-hidden rounded-xl border bg-card"
        >
          <ul className="divide-y">
            {questions.data.items.map((q) => (
              <li key={q.id}>
                <QuestionLink
                  question={q}
                  caseId={caseId}
                  className="flex flex-wrap items-baseline gap-x-4 gap-y-0.5 px-5 py-3 hover:bg-accent"
                >
                  <span className="min-w-0 flex-[1_1_300px] font-medium break-words">
                    {q.text}
                  </span>
                  <span className="text-sm text-muted-foreground">
                    {[
                      standText(q),
                      originText(q),
                      caseId && q.everywhere ? "Asked of every case" : null,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                  <Time
                    value={q.created_at}
                    className="text-sm text-muted-foreground"
                  />
                </QuestionLink>
              </li>
            ))}
          </ul>
        </section>
      ) : (
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyTitle>No questions yet</EmptyTitle>
            <EmptyDescription>
              Ask in your own words. The answer names the entities and files it
              rests on, or says that {caseId ? "the case" : "no case"}{" "}
              {caseId ? "doesn't hold one" : "holds one"}.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      )}
    </div>
  )
}

/** Stays in the case that is open. */
export function QuestionLink({
  question,
  caseId,
  className,
  children,
}: {
  question: Pick<QuestionListed, "id">
  caseId?: string
  className?: string
  children: React.ReactNode
}) {
  return caseId ? (
    <Link
      to="/cases/$caseId/ask/$questionId"
      params={{ caseId, questionId: question.id }}
      className={className}
    >
      {children}
    </Link>
  ) : (
    <Link
      to="/ask/$questionId"
      params={{ questionId: question.id }}
      className={className}
    >
      {children}
    </Link>
  )
}
