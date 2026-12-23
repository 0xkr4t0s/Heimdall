import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  cancelAgentMutation,
  getCaseOptions,
  nextRoundMutation,
  pauseAgentMutation,
  resumeAgentMutation,
  runAgentMutation,
  updateInvestigationMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CaseInvestigationView,
  CaseOut,
  ClueView,
  ProposalOut,
  SessionView,
} from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { Toggle } from "@/components/ui/toggle"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import {
  agentBusy,
  FINAL_STATUS,
  sessionBudgetFacts,
  toolName as nameOf,
  type AgentAction,
} from "@/features/geolocate/agent"
import { needsYou } from "@/features/geolocate/model"
import { OutsideTools } from "@/features/geolocate/outside-tools"
import { useGeointMutation } from "@/features/geolocate/parts"
import { PrivateCalls } from "@/features/geolocate/private-calls"
import {
  SessionBudgetDialog,
  useSession,
} from "@/features/geolocate/session-budget"
import { PlateSuggestions } from "@/features/plates/plate-suggestions"
import { StartedByRule } from "@/features/rules/started-by"
import { cn } from "@/lib/utils"
import { Feed } from "./feed"
import { FindingCard, type Decided } from "./findings"
import {
  allLookups,
  caseInvestigation,
  caseStatusText,
  findingsOf,
  isOpen,
  planToDecide,
  readTrail,
  runActions,
  runLine,
  stillDecided,
  whatLeft,
  type Decision,
} from "./model"
import { NoteBox } from "./note-box"
import { ApprovedPlan, PlanReview } from "./plan"
import { NotAllowed, WhatLeft } from "./sent"
import { useRun } from "./use-run"

// AI-009, GEO-026, UI-007 (docs/13-geolocation.md §4.8): one case investigation, to watch and to steer.
// The plan stands on the left, what it finds in the middle with what it asks above it, and on the
// right what of the case left the machine.

const NO_HINTS: ClueView[] = []

export function RunPage({
  caseId,
  investigationId,
}: {
  caseId: string
  investigationId: string
}) {
  const run = useRun(caseId, investigationId)
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const { state } = run
  const inv = state.data ? caseInvestigation(state.data.investigation) : null

  if (state.data && (!inv || inv.case_id !== caseId))
    return (
      <Unavailable caseId={caseId}>
        {inv ? (
          "It belongs to another case."
        ) : (
          <>
            This one is about where a picture was taken.{" "}
            <Link
              to="/cases/$caseId/geolocate/$investigationId"
              params={{ caseId, investigationId }}
            >
              Open it in the Geolocate workspace
            </Link>
          </>
        )}
      </Unavailable>
    )
  if (state.isError && !state.data)
    return (
      <Unavailable caseId={caseId}>{errorMessage(state.error)}</Unavailable>
    )
  if (!state.data || !inv)
    return (
      <div className="flex h-full flex-col gap-3 p-4">
        <Skeleton className="h-14 w-full" />
        <Skeleton className="flex-1" />
      </div>
    )
  return <Run investigation={inv} kase={kase.data} run={run} />
}

function Unavailable({
  caseId,
  children,
}: {
  caseId: string
  children: React.ReactNode
}) {
  return (
    <div className="px-6 py-10 md:px-10">
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>Investigation not available</EmptyTitle>
          <EmptyDescription>{children}</EmptyDescription>
        </EmptyHeader>
        <Link
          to="/cases/$caseId/investigations"
          params={{ caseId }}
          className="text-accent-foreground hover:underline"
        >
          The case's investigations
        </Link>
      </Empty>
    </div>
  )
}

function Run({
  investigation: inv,
  kase,
  run,
}: {
  investigation: CaseInvestigationView
  kase: CaseOut | undefined
  run: ReturnType<typeof useRun>
}) {
  const { state, steps, gap, proposals, own, toolTitles, offers } = run
  const hints = state.data?.clues ?? NO_HINTS
  const places = state.data?.candidates
  const spending = useSession(inv)
  const [findingsOnly, setFindingsOnly] = React.useState(false)
  const [note, setNote] = React.useState("")
  const noteBox = React.useRef<HTMLTextAreaElement>(null)
  const [answered, setAnswered] = React.useState<Decided>(new Map())
  const decided = React.useMemo(
    () => stillDecided(answered, own),
    [answered, own]
  )
  const decide = (done: ProposalOut[], how: Decision) =>
    setAnswered(
      (was) =>
        new Map([
          ...was,
          ...done.map((proposal) => [proposal.id, { proposal, how }] as const),
        ])
    )

  const findings = React.useMemo(() => {
    const kept = [...decided.values()].map((d) => d.proposal)
    const open = own.filter((p) => !decided.has(p.id))
    return findingsOf([...open, ...kept], places ?? [], hints)
  }, [own, decided, places, hints])
  const entries = React.useMemo(
    () => readTrail(steps, findings),
    [steps, findings]
  )
  const lookups = React.useMemo(() => allLookups(entries), [entries])
  const sent = React.useMemo(
    () => whatLeft(steps, lookups, inv.agent.plan),
    [steps, lookups, inv.agent.plan]
  )

  const toolName = (tool: string) => nameOf(tool, toolTitles)
  const over = FINAL_STATUS.has(inv.status)
  // It needs a hosted model (13 §4.8).
  const canRun = kase?.llm_policy === undefined || kase.llm_policy === "hosted"
  const plan = planToDecide(inv)
  const actions = runActions(inv)
  const goOn = actions.find((a) => a === "resume" || a === "next") ?? null
  const toDecide = findings.filter((f) => isOpen(f, decided)).length
  const none = findingsOnly ? findings.length === 0 : entries.length === 0

  return (
    <div className="flex min-h-full flex-col lg:h-svh lg:min-h-0">
      <Header
        investigation={inv}
        kase={kase}
        actions={actions}
        canRun={canRun}
        spending={spending}
        toolTitles={toolTitles}
      />
      <div className="grid min-h-0 flex-1 max-lg:content-start lg:grid-cols-[17rem_minmax(0,1fr)_18rem]">
        <aside className="flex flex-col gap-6 overflow-y-auto border-b bg-card p-5 max-lg:order-2 lg:border-r lg:border-b-0">
          <Goal investigation={inv} />
          {inv.agent.plan ? (
            <ApprovedPlan
              plan={inv.agent.plan}
              lookups={lookups}
              onChange={
                over || plan
                  ? undefined
                  : () => {
                      setNote((was) => was || "Propose a new plan: ")
                      noteBox.current?.focus()
                    }
              }
            />
          ) : (
            <section className="flex flex-col gap-1.5">
              <h2 className="text-base font-semibold">Plan</h2>
              <p className="text-sm text-text-secondary">
                {plan
                  ? "It has proposed one, which waits for your answer."
                  : over
                    ? "No plan was approved."
                    : "None yet. It looks at what the case has, then proposes one to you."}
              </p>
            </section>
          )}
        </aside>

        <main className="flex min-h-0 min-w-0 flex-col max-lg:order-1">
          <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-6 py-5">
            {plan ? (
              <PlanReview
                key={plan.id}
                investigation={inv}
                plan={plan}
                canRun={canRun}
              />
            ) : null}
            <Asks>
              <PrivateCalls investigation={inv} toolTitles={toolTitles} />
              {inv.agent.calls?.some((c) => c.state === "held") ? (
                <OutsideTools
                  investigation={inv}
                  kase={kase}
                  offers={offers}
                  toolTitles={toolTitles}
                />
              ) : null}
              <PlateSuggestions
                caseId={inv.case_id}
                investigationId={inv.id}
                clues={hints}
              />
            </Asks>
            <section aria-label="Findings" className="flex flex-col">
              <div className="flex flex-wrap items-center gap-3 pb-3">
                <h2 className="text-lg font-semibold">What it has found</h2>
                <span className="text-sm text-muted-foreground">
                  {toDecide ? `${toDecide} to decide on` : null}
                </span>
                <span className="flex-1" />
                <Toggle
                  variant="outline"
                  pressed={findingsOnly}
                  onPressedChange={setFindingsOnly}
                >
                  Findings only
                </Toggle>
              </div>
              {proposals.isError ? (
                <p role="alert" className="pb-3 text-destructive">
                  Couldn't load what it proposed:{" "}
                  {errorMessage(proposals.error)}
                </p>
              ) : null}
              {gap?.error ? (
                <p role="alert" className="pb-3 text-destructive">
                  Couldn't load its earlier steps: {errorMessage(gap.error)}{" "}
                  Findings from then may be missing here; they are under
                  Proposals.
                </p>
              ) : null}
              {none ? (
                <p className="border-t py-3.5 text-text-secondary">
                  {findingsOnly
                    ? "No findings yet."
                    : "Nothing has happened yet."}
                </p>
              ) : (
                <Feed
                  entries={entries}
                  findingsOnly={findingsOnly}
                  caseId={inv.case_id}
                  toolName={toolName}
                  renderFinding={(finding) => (
                    <FindingCard
                      finding={finding}
                      investigation={inv}
                      hints={hints}
                      open={own}
                      decided={decided}
                      onDecided={decide}
                    />
                  )}
                />
              )}
              <p className="border-t pt-3 text-sm text-muted-foreground">
                What you decided on before you opened this page is under{" "}
                <Link
                  to="/cases/$caseId/graph"
                  params={{ caseId: inv.case_id }}
                  className="text-accent-foreground underline underline-offset-2"
                >
                  Graph
                </Link>{" "}
                if you accepted it, and isn't listed here.
              </p>
            </section>
          </div>
          {over || plan ? null : (
            <div className="border-t bg-card px-6 py-3.5 max-lg:border-b">
              <NoteBox
                investigation={inv}
                goOn={canRun ? goOn : null}
                text={note}
                onText={setNote}
                ref={noteBox}
              />
            </div>
          )}
        </main>

        <aside className="flex flex-col gap-7 overflow-y-auto bg-card p-5 max-lg:order-3 lg:border-l">
          <WhatLeft
            sent={sent}
            spent={spending?.budget.used_usd}
            whole={!gap}
            toolName={toolName}
          />
          {over ? null : (
            <NotAllowed investigation={inv}>
              {inv.agent.calls?.some((c) => c.state === "held") ? null : (
                <div className="-mx-3 [&>div]:border-b-0">
                  <OutsideTools
                    investigation={inv}
                    kase={kase}
                    offers={offers}
                    toolTitles={toolTitles}
                  />
                </div>
              )}
            </NotAllowed>
          )}
        </aside>
      </div>
    </div>
  )
}

/** Holds what the agent asks; nothing when it asks nothing. */
function Asks({ children }: { children: React.ReactNode }) {
  return (
    <div className="flex flex-col gap-3 empty:hidden [&>section]:max-h-none [&>section]:shrink-0 [&>section]:rounded-xl [&>section]:border [&>section]:p-5">
      {children}
    </div>
  )
}

function Goal({
  investigation: inv,
}: {
  investigation: CaseInvestigationView
}) {
  return (
    <section className="flex flex-col gap-1.5">
      <h2 className="text-base font-semibold">What it should find out</h2>
      <p className="text-sm break-words whitespace-pre-line text-text-secondary">
        {inv.goal}
      </p>
      {inv.subject_sha256 ? (
        <EvidenceLink
          caseId={inv.case_id}
          sha256={inv.subject_sha256}
          className="self-start text-sm text-accent-foreground hover:underline"
        >
          Open the text it starts from
        </EvidenceLink>
      ) : null}
      <StartedByRule investigationId={inv.id} />
    </section>
  )
}

// ---------- the header ----------

const LINE_TONE = {
  neutral: "text-text-secondary",
  ai: "text-ai",
  warning: "text-warning",
}

function Header({
  investigation: inv,
  kase,
  actions,
  canRun,
  spending,
  toolTitles,
}: {
  investigation: CaseInvestigationView
  kase: CaseOut | undefined
  actions: AgentAction[]
  canRun: boolean
  spending: SessionView | undefined
  toolTitles: Record<string, string>
}) {
  const [raising, setRaising] = React.useState(false)
  const path = { investigation_id: inv.id }
  const act = {
    run: useGeointMutation(inv.id, runAgentMutation()),
    next: useGeointMutation(inv.id, nextRoundMutation()),
    pause: useGeointMutation(inv.id, pauseAgentMutation()),
    resume: useGeointMutation(inv.id, resumeAgentMutation()),
    cancel: useGeointMutation(inv.id, cancelAgentMutation()),
  }
  const update = useGeointMutation(inv.id, updateInvestigationMutation())
  const pending =
    update.isPending || Object.values(act).some((m) => m.isPending)
  const over = FINAL_STATUS.has(inv.status)
  const line = runLine(inv, toolTitles)
  const starts = (a: AgentAction) => a !== "pause" && a !== "cancel"
  const label: Record<AgentAction, string> = {
    run: spending?.session ? "Go on" : "Start",
    next: "Next step",
    pause: "Pause",
    resume: "Go on",
    cancel: "Stop and keep findings",
  }

  return (
    <header className="flex flex-wrap items-center gap-x-6 gap-y-3 border-b bg-card px-6 py-3">
      <div className="flex min-w-0 flex-[1_1_20rem] flex-col gap-0.5">
        <h1 className="text-xl font-semibold tracking-tight break-words">
          {inv.title}
        </h1>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm text-muted-foreground">
          <nav aria-label="Breadcrumb" className="flex gap-1.5">
            <Link
              to="/cases/$caseId"
              params={{ caseId: inv.case_id }}
              className="max-w-56 truncate hover:text-foreground"
            >
              {kase?.title ?? "Case"}
            </Link>
            <span aria-hidden="true">/</span>
            <Link
              to="/cases/$caseId/investigations"
              params={{ caseId: inv.case_id }}
              className="hover:text-foreground"
            >
              Investigations
            </Link>
          </nav>
          <Status investigation={inv} />
        </div>
        <p
          role="status"
          className={cn("text-sm", LINE_TONE[line?.tone ?? "neutral"])}
        >
          {!canRun && !over
            ? "This case doesn't allow a hosted model, so it can't go on."
            : line?.text}
        </p>
      </div>
      {spending ? (
        <Budget
          spending={spending}
          onRaise={over ? undefined : () => setRaising(true)}
          out={line?.budget ?? false}
        />
      ) : null}
      <div className="flex flex-wrap gap-2">
        {actions.map((a) => (
          <Button
            key={a}
            variant={starts(a) ? "default" : "outline"}
            disabled={pending || (starts(a) && !canRun)}
            onClick={() => act[a].mutate({ path })}
          >
            {label[a]}
          </Button>
        ))}
        {agentBusy(inv) ? null : (
          <Button
            variant="outline"
            disabled={pending}
            onClick={() =>
              update.mutate({
                path,
                body: { status: inv.status === "closed" ? "open" : "closed" },
              })
            }
          >
            {inv.status === "closed" ? "Reopen" : "Close"}
          </Button>
        )}
      </div>
      {raising && spending ? (
        <SessionBudgetDialog
          investigation={inv}
          view={spending}
          canGoOn={actions.includes("resume") && canRun}
          onClose={() => setRaising(false)}
        />
      ) : null}
    </header>
  )
}

function Status({
  investigation: inv,
}: {
  investigation: CaseInvestigationView
}) {
  const text = caseStatusText(inv)
  if (needsYou(inv)) return <StateMark state="needs_you" label={text} />
  if (inv.status === "confirmed")
    return <StateMark state="checked" label="Place confirmed by you" />
  return <span>{text}</span>
}

function Budget({
  spending,
  out,
  onRaise,
}: {
  spending: SessionView
  /** It has run out, and that is why the agent waits. */
  out: boolean
  onRaise?: () => void
}) {
  const { budget } = spending
  const [spent, minutes] = sessionBudgetFacts(budget)
  const share = (used: number, max: number) =>
    max > 0 ? Math.min(100, (100 * used) / max) : 100
  return (
    <div
      role="group"
      aria-label="Budget used"
      className="flex flex-wrap items-center gap-x-5 gap-y-2 text-sm tabular-nums"
    >
      <Meter
        label="Minutes used"
        text={`${minutes.line} min`}
        value={share(budget.used_minutes, budget.max_minutes)}
      />
      <Meter
        label="Dollars used"
        text={spent.line}
        value={share(budget.used_usd, budget.max_usd)}
      />
      {onRaise ? (
        <Button variant={out ? "default" : "outline"} onClick={onRaise}>
          {out ? "Raise the budget" : "Change budget"}
        </Button>
      ) : null}
    </div>
  )
}

function Meter({
  label,
  text,
  value,
}: {
  label: string
  text: string
  value: number
}) {
  return (
    <div className="flex w-32 flex-col gap-1">
      <span>{text}</span>
      <Progress value={value} aria-label={label} />
    </div>
  )
}
