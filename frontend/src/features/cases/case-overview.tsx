import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"

import {
  getCaseOptions,
  latestSuggestionsOptions,
  latestSummaryOptions,
  listEvidenceOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { AskBox } from "@/features/ask/ask-box"
import { CaseAiUsage } from "@/features/case-ai/ai-usage"
import { CaseSummaryCard, NextStepsCard } from "@/features/case-ai/case-ai"
import { CrossCaseMatches } from "@/features/entities/cross-case-matches"
import { invalidateGraph } from "@/features/entities/invalidate"
import { MergeSuggestions } from "@/features/entities/merge-suggestions"
import { CaseReference } from "@/features/entities/reference-shelf"
import { CaseSanctions } from "@/features/entities/sanctions"
import { count } from "@/features/inbox/model"
import { useInbox } from "@/features/inbox/use-inbox"
import { namesOf } from "./case-says"
import { useCaseVisit } from "./case-visit"
import { LlmPolicyField } from "./llm-policy"
import { CaseChanges, useCaseWork, type CaseWork } from "./overview-changes"
import { CouldNotLoad } from "./overview-parts"
import { CaseQuestion } from "./overview-question"
import { CaseSays } from "./overview-says"
import { LastNote, NewestEvidence } from "./overview-side"
import { CaseWaiting, waitingIn } from "./overview-waiting"

// UI-013: the case's question, what waits, what the case says so far and what changed since the
// operator last looked. A part with nothing to say takes no room.
export function CaseOverview({ caseId }: { caseId: string }) {
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  // The layout says so when the case can't be read.
  if (!kase.data) return <Skeleton className="h-32" />
  return <Overview key={caseId} kase={kase.data} />
}

function Overview({ kase }: { kase: CaseOut }) {
  const caseId = kase.id
  const since = useCaseVisit(caseId)
  const { query: inboxQuery, inbox } = useInbox()
  const { query: workQuery, work } = useCaseWork(
    caseId,
    since === undefined ? undefined : (since ?? kase.created_at)
  )
  const evidence = useQuery(
    listEvidenceOptions({ path: { case_id: caseId }, query: { limit: 200 } })
  )
  const files = evidence.data?.items
  const counted = (n: number) =>
    n === files?.length && evidence.data?.next_cursor ? `${n}+` : String(n)
  const newFiles = since
    ? (files?.filter((e) => Date.parse(e.captured_at) > Date.parse(since))
        .length ?? 0)
    : 0
  const waiting = inbox ? waitingIn(inbox, caseId) : []
  const isNew = (at: string) =>
    Boolean(since) && Date.parse(at) > Date.parse(since ?? "")
  const changes =
    (work?.finished.length ?? 0) +
    (newFiles ? 1 : 0) +
    waiting.filter((w) => isNew(w.since)).length
  useFreshCase(caseId, work, waiting.map((w) => w.id).join())

  return (
    <div className="flex flex-wrap items-start gap-x-10 gap-y-7">
      <div className="flex min-w-0 flex-[3_1_560px] flex-col gap-7">
        <CaseQuestion caseId={caseId} description={kase.description}>
          {since && work && inbox && evidence.data ? (
            <p className="text-sm text-muted-foreground">
              Last opened here <Time value={since} />.{" "}
              {changes
                ? `${count(changes, "thing")} ${changes === 1 ? "has" : "have"} changed since.`
                : "Nothing has changed since."}
            </p>
          ) : null}
        </CaseQuestion>
        {inboxQuery.isError && !inboxQuery.data ? (
          <CouldNotLoad what="what waits" error={inboxQuery.error} />
        ) : null}
        {inbox ? (
          <CaseWaiting
            items={waiting}
            since={since ?? null}
            unlisted={inbox.waiting.length < inbox.total}
          />
        ) : null}
        <MergeSuggestions caseId={caseId} />
        <CaseSays kase={kase} nameOf={namesOf(files)} />
        {since === undefined ? null : (
          <CaseChanges
            caseId={caseId}
            work={work}
            error={workQuery.error}
            since={since}
            newFiles={newFiles ? counted(newFiles) : null}
          />
        )}
        <CaseSanctions caseId={caseId} />
        <CaseReference caseId={caseId} />
        <CrossCaseMatches caseId={caseId} />
        <AskBox caseId={caseId} />
        <Drafts kase={kase} />
      </div>
      <aside
        aria-label="About this case"
        className="flex min-w-0 flex-[1_1_280px] flex-col gap-7"
      >
        <NewestEvidence
          caseId={caseId}
          total={files ? counted(files.length) : undefined}
        />
        <div className="flex flex-col gap-3">
          <LlmPolicyField kase={kase} />
          <Usage caseId={caseId} />
        </div>
        <LastNote caseId={caseId} />
        <p className="text-sm text-muted-foreground">
          Created <Time value={kase.created_at} />. Last change{" "}
          <Time value={kase.updated_at} />.
        </p>
      </aside>
    </div>
  )
}

/** Reads the page again when work in the case starts, ends or begins to wait. */
function useFreshCase(
  caseId: string,
  work: CaseWork | undefined,
  waiting: string
) {
  const queryClient = useQueryClient()
  const now = work
    ? [...work.running, ...work.finished].map((w) => w.id).join() + waiting
    : undefined
  const before = React.useRef(now)
  React.useEffect(() => {
    if (before.current !== undefined && before.current !== now) {
      void invalidateGraph(queryClient)
      void queryClient.invalidateQueries({
        predicate: ({ queryKey: [key] }) => {
          const { _id, path } = (key ?? {}) as {
            _id?: string
            path?: { case_id?: string }
          }
          return path?.case_id === caseId || _id === "getInvestigation"
        },
      })
    }
    before.current = now
  }, [now, caseId, queryClient])
}

/** AI-011: what the case's AI has used, read again when a summary has ended. */
function Usage({ caseId }: { caseId: string }) {
  const summary = useQuery(latestSummaryOptions({ path: { case_id: caseId } }))
  return (
    <CaseAiUsage
      caseId={caseId}
      pending={Boolean(summary.data?.pending_job_id)}
    />
  )
}

// AI-003, AI-004: the summary and the suggested next steps once there are any. Before that, a button
// for each, which opens its card and sends nothing yet. With AI off there is nothing to offer.
function Drafts({ kase }: { kase: CaseOut }) {
  const path = { case_id: kase.id }
  const summary = useQuery(latestSummaryOptions({ path }))
  const steps = useQuery(latestSuggestionsOptions({ path }))
  const [opened, setOpened] = React.useState({ summary: false, steps: false })
  const says = (q: typeof summary | typeof steps) =>
    q.isError || Boolean(q.data?.latest ?? q.data?.pending_job_id)
  const showSummary = opened.summary || says(summary)
  const showSteps = opened.steps || says(steps)
  const offered =
    kase.llm_policy === "hosted" || kase.llm_policy === "local_only"
  return (
    <>
      {showSummary ? (
        <Opened focus={opened.summary}>
          <CaseSummaryCard kase={kase} />
        </Opened>
      ) : null}
      {showSteps ? (
        <Opened focus={opened.steps}>
          <NextStepsCard kase={kase} />
        </Opened>
      ) : null}
      {offered && summary.data && steps.data && !(showSummary && showSteps) ? (
        <div className="flex flex-wrap gap-2">
          {showSummary ? null : (
            <Button
              variant="outline"
              size="sm"
              onClick={() => setOpened((o) => ({ ...o, summary: true }))}
            >
              Write a summary…
            </Button>
          )}
          {showSteps ? null : (
            <Button
              variant="outline"
              size="sm"
              onClick={() => setOpened((o) => ({ ...o, steps: true }))}
            >
              Suggest what to run next…
            </Button>
          )}
        </div>
      ) : null}
    </>
  )
}

/** The button that opened a card is gone, so the card's first field takes the focus. */
function Opened({
  focus,
  children,
}: {
  focus: boolean
  children: React.ReactNode
}) {
  const card = React.useRef<HTMLDivElement>(null)
  React.useEffect(() => {
    if (focus) card.current?.querySelector("input")?.focus()
  }, [focus])
  return <div ref={card}>{children}</div>
}
