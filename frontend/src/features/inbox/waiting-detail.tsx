import * as React from "react"
import {
  useMutation,
  useQuery,
  useQueryClient,
  type UseMutationOptions,
} from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  acceptMergeSuggestionMutation,
  agentToolsOptions,
  allowOutsideToolsMutation,
  cancelJobMutation,
  getCaseOptions,
  getInboxQueryKey,
  getInvestigationOptions,
  getInvestigationQueryKey,
  getJobOptions,
  listAlertsOptions,
  listProposalsOptions,
  markAlertsSeenMutation,
  nextRoundMutation,
  rejectMergeSuggestionMutation,
  resumeAgentMutation,
  resumeRunMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  InboxAlerts,
  InboxInvestigation,
  InboxMerge,
  InboxProposals,
  InboxRecipe,
  InboxRun,
  GeointState,
} from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { useSourceTitle, useToolTitles } from "@/features/adapters/tool-titles"
import { invalidateGraph } from "@/features/entities/invalidate"
import {
  agentControls,
  runningCalls,
  toolName,
} from "@/features/geolocate/agent"
import { BudgetDialog } from "@/features/geolocate/agent-bar"
import {
  candidateName,
  evidenceUrl,
  sortCandidates,
  topScore,
} from "@/features/geolocate/model"
import { HeldCalls } from "@/features/geolocate/outside-tools"
import { schemaLabel } from "@/features/graph/model"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { AlertBody, canHaveRule } from "@/features/monitors/alert-card"
import { invalidateMonitors, ruleOf } from "@/features/monitors/model"
import { RuleDialog } from "@/features/rules/rule-dialog"
import { AlertStarts, StartedByRule } from "@/features/rules/started-by"
import { keyFor } from "./keys"
import {
  aboutText,
  canRaise,
  count,
  describe,
  evidenceName,
  isCaseInvestigation,
  listed,
  placesText,
  proposedKinds,
  sentence,
} from "./model"
import { readUntilResumed } from "./resumed"
import type { WaitingItem } from "./use-inbox"

/** Keys that answer a question wait this long, so a double press can't answer the next one too. */
const READ_FIRST_MS = 700
const PLACES_SHOWN = 4
const NAMES_SHOWN = 8
const ALERTS_SHOWN = 3

type Shared = { later: boolean; onLater: () => void }

// The chosen item: what it is about, and its action. Enter opens what it is about, Y and N answer a
// question, H puts it off. The keys press the buttons that show them.
export function WaitingDetail({
  item,
  now,
  ...shared
}: { item: WaitingItem; now: string } & Shared) {
  switch (item.kind) {
    case "run":
      return <RunDetail item={item} now={now} {...shared} />
    case "alerts":
      return <AlertsDetail item={item} {...shared} />
    case "recipe":
      return <RecipeDetail item={item} {...shared} />
    case "investigation":
      return <InvestigationDetail item={item} {...shared} />
    case "proposals":
      return <ProposalsDetail item={item} {...shared} />
    case "merge":
      return <MergeDetail item={item} {...shared} />
  }
}

// ---------- pieces ----------

function Heading({ title, text }: { title: string; text?: React.ReactNode }) {
  return (
    <div className="flex flex-col gap-1">
      <h2 className="text-lg font-semibold break-words">{title}</h2>
      {text ? (
        <p className="break-words whitespace-pre-line text-text-secondary">
          {text}
        </p>
      ) : null}
    </div>
  )
}

function CaseLink({ item }: { item: WaitingItem }) {
  if (!item.case) return null
  const work =
    item.kind === "run"
      ? { jobId: item.job_id, investigationId: item.investigation_id }
      : item.kind === "recipe"
        ? { jobId: item.job_id }
        : item.kind === "investigation"
          ? { investigationId: item.investigation_id }
          : {}
  return (
    <>
      <StartedByRule {...work} />
      <p className="text-sm text-muted-foreground">
        In{" "}
        <Link
          to="/cases/$caseId"
          params={{ caseId: item.case.id }}
          className="text-accent-foreground hover:underline"
        >
          {item.case.title}
        </Link>
      </p>
    </>
  )
}

function Key({ name }: { name: string }) {
  return (
    <kbd
      aria-hidden="true"
      className="rounded border border-current px-1 font-mono text-xs opacity-75"
    >
      {name}
    </kbd>
  )
}

/** What a key presses, on the button or link that shows it. */
const pressedBy = (key: string) => ({
  "data-key": key.toLowerCase(),
  "aria-keyshortcuts": key,
})

/** The actions, the main one first, then Later. Their keys work anywhere on the screen. */
function Actions({
  later,
  onLater,
  children,
}: Shared & { children: React.ReactNode }) {
  const row = React.useRef<HTMLDivElement>(null)
  React.useEffect(() => {
    const shownAt = performance.now()
    const onKeyDown = (event: KeyboardEvent) => {
      const key = keyFor(event)
      if (!key) return
      const target = [
        ...(row.current?.querySelectorAll<HTMLElement>("[data-key]") ?? []),
      ].find((el) => el.dataset.key === key)
      if (!target) return
      event.preventDefault()
      const answers = key === "y" || key === "n"
      if (answers && performance.now() - shownAt < READ_FIRST_MS) return
      target.click()
    }
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [])
  return (
    <div ref={row} className="flex flex-wrap gap-2">
      {children}
      <Button variant="outline" onClick={onLater} {...pressedBy("H")}>
        {later ? "Not later" : "Later"}
        <Key name="H" />
      </Button>
    </div>
  )
}

/** A mutation that stays pending until the list has been read again, so nothing is answered twice. */
function useAnswer<TData, TError, TVariables>(
  options: UseMutationOptions<TData, TError, TVariables>,
  done: string,
  refresh?: () => Promise<unknown>
) {
  const queryClient = useQueryClient()
  return useMutation<TData, TError, TVariables>({
    ...options,
    onSuccess: async () => {
      toast.success(done)
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: getInboxQueryKey() }),
        refresh?.(),
      ])
    },
    onError: (e) => {
      toast.error(errorMessage(e))
      // It may have been dealt with elsewhere.
      void queryClient.invalidateQueries({ queryKey: getInboxQueryKey() })
    },
  })
}

function LoadError({ error }: { error: unknown }) {
  return (
    <p role="alert" className="text-destructive">
      Couldn't load the details: {errorMessage(error)}
    </p>
  )
}

// ---------- a browser that needs a person ----------

function RunDetail({
  item,
  now,
  ...shared
}: { item: InboxRun; now: string } & Shared) {
  const sourceTitle = useSourceTitle()
  const job = useQuery(getJobOptions({ path: { job_id: item.job_id } }))
  const run = job.data?.runs.find((r) => r.id === item.run_id)
  const others =
    job.data?.runs.filter(
      (r) => r.id !== item.run_id && !TERMINAL_JOB.has(r.status)
    ).length ?? 0
  const queryClient = useQueryClient()
  const resume = useAnswer(resumeRunMutation(), "Resuming the run", () =>
    readUntilResumed(queryClient, item.run_id)
  )
  const cancel = useAnswer(cancelJobMutation(), "Cancelled the job")
  const pending = resume.isPending || cancel.isPending
  const about = aboutText(item.about)
  const left = item.expires_at
    ? Math.ceil((Date.parse(item.expires_at) - Date.parse(now)) / 60_000)
    : null

  return (
    <div className="flex flex-col gap-3.5">
      <Heading
        title={describe(item, sourceTitle).title}
        text={sentence(item.reason)}
      />
      {about ? (
        <p className="break-words text-text-secondary">Working on {about}.</p>
      ) : null}
      {left !== null ? (
        <p className="font-medium text-warning">
          {left > 0
            ? `It gives up in ${count(left, "minute")}.`
            : "It is about to give up."}
        </p>
      ) : null}
      <CaseLink item={item} />
      {job.isError ? <LoadError error={job.error} /> : null}
      <Actions {...shared}>
        {run?.queue === "browser" ? (
          <Link
            to="/cases/$caseId/jobs/$jobId/handoff/$runId"
            params={{
              caseId: item.case.id,
              jobId: item.job_id,
              runId: item.run_id,
            }}
            className={buttonVariants({ variant: "warning" })}
            {...pressedBy("Enter")}
          >
            Open the browser
            <Key name="Enter" />
          </Link>
        ) : (
          <Button
            variant="warning"
            disabled={!run || pending}
            onClick={() => resume.mutate({ path: { run_id: item.run_id } })}
            {...pressedBy("Enter")}
          >
            Resume
            <Key name="Enter" />
          </Button>
        )}
        <Button
          variant="outline"
          disabled={!run || pending}
          onClick={() => cancel.mutate({ path: { job_id: item.job_id } })}
        >
          {others
            ? `Cancel the job and ${count(others, "other run")}`
            : "Cancel the job"}
        </Button>
      </Actions>
    </div>
  )
}

// ---------- a recipe that asks to choose images ----------

function RecipeDetail({ item, ...shared }: { item: InboxRecipe } & Shared) {
  const sourceTitle = useSourceTitle()
  const cancel = useAnswer(cancelJobMutation(), "Cancelled the job")
  const { title, detail } = describe(item, sourceTitle)
  return (
    <div className="flex flex-col gap-3.5">
      <Heading title={title} text={detail} />
      <CaseLink item={item} />
      <Actions {...shared}>
        <Link
          to="/cases/$caseId/jobs/$jobId"
          params={{ caseId: item.case.id, jobId: item.job_id }}
          className={buttonVariants()}
          {...pressedBy("Enter")}
        >
          Choose them
          <Key name="Enter" />
        </Link>
        <Button
          variant="outline"
          disabled={cancel.isPending}
          onClick={() => cancel.mutate({ path: { job_id: item.job_id } })}
        >
          Cancel the job
        </Button>
      </Actions>
    </div>
  )
}

// ---------- alerts ----------

function AlertsDetail({ item, ...shared }: { item: InboxAlerts } & Shared) {
  const queryClient = useQueryClient()
  const sourceTitle = useSourceTitle()
  const alerts = useQuery(
    listAlertsOptions({
      query: {
        seen: false,
        limit: 200,
        ...(item.monitor_id ? { monitor_id: item.monitor_id } : {}),
      },
    })
  )
  const seen = useAnswer(markAlertsSeenMutation(), "Marked as seen", () =>
    invalidateMonitors(queryClient)
  )
  const own = alerts.data?.items.filter((a) => item.alert_ids.includes(a.id))
  const shown = own?.slice(0, ALERTS_SHOWN)
  const more = item.alerts - (shown?.length ?? 0)
  const { title, detail } = describe(item, sourceTitle)
  const [ruling, setRuling] = React.useState(false)
  const newest = own?.[0]
  const rule = newest ? ruleOf(newest) : null
  return (
    <div className="flex flex-col gap-3.5">
      <Heading title={title} text={`${detail}.`} />
      {alerts.isError ? (
        <LoadError error={alerts.error} />
      ) : shown ? (
        shown.map((a) => (
          <div key={a.id} className="flex flex-col gap-2 border-t pt-3">
            {shown.length > 1 ? (
              <p className="text-sm font-medium break-words">{a.title}</p>
            ) : null}
            <AlertBody alert={a} />
            <AlertStarts alert={a} />
          </div>
        ))
      ) : (
        <Skeleton className="h-24 w-full" />
      )}
      {shown && more > 0 ? (
        <p className="text-sm text-muted-foreground">
          And {count(more, "more alert")}, on the Monitors screen.
        </p>
      ) : null}
      <CaseLink item={item} />
      <Actions {...shared}>
        <Link
          to="/monitors"
          search={rule ? { rule } : {}}
          className={buttonVariants()}
          {...pressedBy("Enter")}
        >
          {rule ? "Go to the rule" : "Open Monitors"}
          <Key name="Enter" />
        </Link>
        <Button
          variant="outline"
          disabled={!own || seen.isPending}
          onClick={() => seen.mutate({ body: { ids: item.alert_ids } })}
          {...pressedBy("Y")}
        >
          {item.alert_ids.length > 1
            ? `Mark ${item.alert_ids.length} as seen`
            : "Mark as seen"}
          <Key name="Y" />
        </Button>
        {newest && canHaveRule(newest) ? (
          <Button variant="outline" onClick={() => setRuling(true)}>
            When this happens again…
          </Button>
        ) : null}
      </Actions>
      {ruling && newest?.case_id ? (
        <RuleDialog
          target={{
            caseId: newest.case_id,
            monitorId: newest.monitor_id,
            alert: newest,
          }}
          onClose={() => setRuling(false)}
        />
      ) : null}
    </div>
  )
}

// ---------- an investigation ----------

function InvestigationDetail({
  item,
  ...shared
}: { item: InboxInvestigation } & Shared) {
  const queryClient = useQueryClient()
  const path = { investigation_id: item.investigation_id }
  const state = useQuery(
    getInvestigationOptions({ path, query: { max_steps: 0 } })
  )
  const kase = useQuery(getCaseOptions({ path: { case_id: item.case.id } }))
  const sourceTitle = useSourceTitle()
  const [raising, setRaising] = React.useState(false)
  const refresh = () =>
    queryClient.invalidateQueries({
      queryKey: getInvestigationQueryKey({ path }),
    })
  const resume = useAnswer(
    resumeAgentMutation(),
    item.reason === "outside_tools"
      ? "The agent goes on without outside tools"
      : "The agent goes on",
    refresh
  )
  const next = useAnswer(nextRoundMutation(), "Started the next round", refresh)
  const inv = state.data?.investigation
  const aiOff = kase.data?.llm_policy === "disabled"
  const actions = inv && !aiOff ? agentControls(inv).actions : []
  const budget = canRaise(item)
  const goesOn = item.reason === "step" || item.reason === "round_failed"
  const pending = resume.isPending || next.isPending
  const ofCase = isCaseInvestigation(item)
  // Without a picture there is nothing to compare side by side (GEO-026).
  const ready = !ofCase && item.reason === "done" && item.open_candidates > 0

  if (item.reason === "outside_tools")
    return (
      <OutsideToolsDetail
        item={item}
        state={state.data}
        error={state.error}
        onGoOn={() => resume.mutate({ path })}
        goingOn={resume.isPending}
        refresh={refresh}
        {...shared}
      />
    )

  const { title, detail } = describe(item, sourceTitle)
  return (
    <div className="flex flex-col gap-3.5">
      {ofCase ? null : <Subject item={item} kind={inv?.subject_kind} />}
      <Heading
        title={
          item.reason === "done" && !ofCase
            ? `${sentence(placesText(item))}.`
            : title
        }
        text={item.detail || (item.reason === "done" ? undefined : detail)}
      />
      {ofCase && item.subject ? (
        <p className="break-words text-text-secondary">
          It starts from {evidenceName(item.subject)}.
        </p>
      ) : null}
      {item.detail && ["done", "step", "plan"].includes(item.reason ?? "") ? (
        <p className="text-xs text-muted-foreground">Written by the agent</p>
      ) : null}
      <CaseLink item={item} />
      {state.isError ? <LoadError error={state.error} /> : null}
      {item.open_candidates ? <Places state={state.data} /> : null}
      {aiOff && !ready ? (
        <p className="text-sm text-muted-foreground">
          AI is off for this case, so the agent can't go on.
        </p>
      ) : null}
      <Actions {...shared}>
        {budget && !aiOff ? (
          <Button
            disabled={!inv}
            onClick={() => setRaising(true)}
            {...pressedBy("Enter")}
          >
            Raise the budget
            <Key name="Enter" />
          </Button>
        ) : null}
        <OpenInvestigation
          item={item}
          label={
            ready
              ? "Check it"
              : item.reason === "plan"
                ? "Read the plan"
                : budget && !aiOff
                  ? "Open it"
                  : "Open the investigation"
          }
          main={!budget || aiOff}
          check={ready}
        />
        {goesOn && actions.includes("resume") ? (
          <Button
            variant="outline"
            disabled={pending}
            onClick={() => resume.mutate({ path })}
          >
            Let the agent go on
          </Button>
        ) : goesOn && actions.includes("next") ? (
          <Button
            variant="outline"
            disabled={pending}
            onClick={() => next.mutate({ path })}
          >
            Start the next round
          </Button>
        ) : null}
      </Actions>
      {raising && inv ? (
        <BudgetDialog
          investigation={inv}
          canGoOn={actions.includes("resume")}
          onClose={() => setRaising(false)}
        />
      ) : null}
    </div>
  )
}

function OpenInvestigation({
  item,
  label,
  main,
  check,
}: {
  item: InboxInvestigation
  label: string
  /** The item's own action, so Enter opens it. */
  main: boolean
  /** Opens the screen that checks one place, not the whole workspace. */
  check: boolean
}) {
  return (
    <Link
      to={
        isCaseInvestigation(item)
          ? "/cases/$caseId/investigations/$investigationId"
          : check
            ? "/cases/$caseId/geolocate/$investigationId/check"
            : "/cases/$caseId/geolocate/$investigationId"
      }
      params={{
        caseId: item.case.id,
        investigationId: item.investigation_id,
      }}
      className={buttonVariants({ variant: main ? "default" : "outline" })}
      {...(main ? pressedBy("Enter") : {})}
    >
      {label}
      {main ? <Key name="Enter" /> : null}
    </Link>
  )
}

function Subject({
  item,
  kind,
}: {
  item: InboxInvestigation
  kind: string | undefined
}) {
  if (!item.subject) return null
  const src = evidenceUrl(item.subject.sha256, item.case.id)
  const className = "max-h-[45vh] w-full rounded-lg bg-media object-contain"
  if (!kind) return <Skeleton className="aspect-video w-full" />
  return kind === "video" ? (
    <video
      src={src}
      controls
      preload="metadata"
      aria-label="The video in question"
      className={className}
    />
  ) : (
    <img src={src} alt="The picture in question" className={className} />
  )
}

/** The best places still open, each with its score on the same scale as in the workspace. */
function Places({ state }: { state: GeointState | undefined }) {
  if (!state) return <Skeleton className="h-20 w-full" />
  const open = sortCandidates(state.candidates).filter(
    (c) => c.status === "proposed"
  )
  const top = topScore(state.clues)
  const more = open.length - PLACES_SHOWN
  return (
    <ul aria-label="Places that fit" className="border-t">
      {open.slice(0, PLACES_SHOWN).map((c) => (
        <li key={c.id} className="flex items-center gap-3 border-b py-2">
          <span className="min-w-0 flex-1 break-words">{candidateName(c)}</span>
          {typeof c.score === "number" ? (
            <span
              title={`Score ${c.score.toFixed(2)}. A place that every clue supports could reach ${top.toFixed(2)}.`}
              className="flex shrink-0 items-center gap-3 text-xs text-muted-foreground tabular-nums"
            >
              <span
                aria-hidden="true"
                className="h-1.5 w-24 overflow-hidden rounded-full bg-secondary"
              >
                <span
                  className="block h-full rounded-full bg-muted-foreground"
                  style={{
                    width: `${Math.max(0, Math.min(1, c.score / top)) * 100}%`,
                  }}
                />
              </span>
              <span className="sr-only">score </span>
              {c.score.toFixed(2)}
            </span>
          ) : null}
        </li>
      ))}
      {more > 0 ? (
        <li className="py-2 text-sm text-muted-foreground">
          And {count(more, "more place", "more places")}
        </li>
      ) : null}
    </ul>
  )
}

/** GEO-014: what would leave, before the operator says whether it may. */
function OutsideToolsDetail({
  item,
  state,
  error,
  onGoOn,
  goingOn,
  refresh,
  ...shared
}: {
  item: InboxInvestigation
  state: GeointState | undefined
  error: unknown
  onGoOn: () => void
  goingOn: boolean
  refresh: () => Promise<unknown>
} & Shared) {
  const path = { investigation_id: item.investigation_id }
  const tools = useQuery(agentToolsOptions({ path }))
  const installed = useToolTitles()
  const allow = useAnswer(
    allowOutsideToolsMutation(),
    "Outside tools allowed for this investigation",
    refresh
  )
  const inv = state?.investigation
  const held = inv ? agentControls(inv).held : []
  const running = runningCalls(inv?.agent)
  const canGoOn = inv?.status === "waiting" || inv?.agent?.paused
  const pending = allow.isPending || goingOn
  const outside = (tools.data?.tools ?? []).filter((t) => t.approval !== "auto")
  const titles = {
    ...installed,
    ...Object.fromEntries(outside.map((t) => [t.tool, t.title])),
  }
  return (
    <div className="flex flex-col gap-3.5">
      <Heading
        title="Allow outside tools for this investigation?"
        text="The agent wants to send this to services on the internet:"
      />
      {error ? (
        <LoadError error={error} />
      ) : inv ? (
        <HeldCalls calls={held} caseId={item.case.id} toolTitles={titles} />
      ) : (
        <Skeleton className="h-24 w-full" />
      )}
      <p className="text-sm text-text-secondary">
        Allowing holds for the rest of this investigation, without asking again
        {outside.length ? `, for ${listed(outside.map((t) => t.title))}` : ""}.
        You can withdraw it in the investigation.
      </p>
      <CaseLink item={item} />
      <Actions {...shared}>
        <Button
          disabled={!held.length || pending}
          onClick={() => allow.mutate({ path })}
          {...pressedBy("Y")}
        >
          Allow outside tools
          <Key name="Y" />
        </Button>
        <Button
          variant="outline"
          disabled={!held.length || !canGoOn || pending}
          onClick={onGoOn}
          {...pressedBy("N")}
        >
          Go on without them
          <Key name="N" />
        </Button>
        <Link
          to={
            isCaseInvestigation(item)
              ? "/cases/$caseId/investigations/$investigationId"
              : "/cases/$caseId/geolocate/$investigationId"
          }
          params={{
            caseId: item.case.id,
            investigationId: item.investigation_id,
          }}
          className={buttonVariants({ variant: "outline" })}
          {...pressedBy("Enter")}
        >
          Open the investigation
          <Key name="Enter" />
        </Link>
      </Actions>
      {inv && !canGoOn && running.length ? (
        <p className="text-xs text-muted-foreground">
          Going on without them is possible once{" "}
          {listed(running.map((c) => toolName(c.tool, titles)))} has finished.
        </p>
      ) : null}
    </div>
  )
}

// ---------- proposals ----------

function ProposalsDetail({
  item,
  ...shared
}: { item: InboxProposals } & Shared) {
  const sourceTitle = useSourceTitle()
  const proposals = useQuery(
    listProposalsOptions({ path: { case_id: item.case.id } })
  )
  const own = proposals.data?.items.filter((p) => p.run_id === item.run_id)
  const more = (own?.length ?? 0) - NAMES_SHOWN
  return (
    <div className="flex flex-col gap-3.5">
      <Heading
        title={describe(item, sourceTitle).title}
        text={`${proposedKinds(item)}, with ${count(item.statements, "value")}. Nothing enters the graph until you accept it.`}
      />
      {proposals.isError ? (
        <LoadError error={proposals.error} />
      ) : own ? (
        <ul aria-label="Proposed" className="border-t">
          {own.slice(0, NAMES_SHOWN).map((p) => (
            <li key={p.id} className="flex items-center gap-3 border-b py-2">
              <span className="min-w-0 flex-1 break-words">{p.caption}</span>
              <span className="shrink-0 text-sm text-muted-foreground">
                {schemaLabel(p.entity_schema)}
              </span>
            </li>
          ))}
          {more > 0 ? (
            <li className="py-2 text-sm text-muted-foreground">
              And {more} more
            </li>
          ) : null}
        </ul>
      ) : (
        <Skeleton className="h-24 w-full" />
      )}
      <StateMark state="not_checked" label="Not checked, written by AI" />
      <CaseLink item={item} />
      <Actions {...shared}>
        {item.investigation_id ? (
          <Link
            to="/cases/$caseId/investigations/$investigationId"
            params={{
              caseId: item.case.id,
              investigationId: item.investigation_id,
            }}
            className={buttonVariants()}
            {...pressedBy("Enter")}
          >
            Review them in the investigation
            <Key name="Enter" />
          </Link>
        ) : (
          <Link
            to="/cases/$caseId/proposals"
            params={{ caseId: item.case.id }}
            className={buttonVariants()}
            {...pressedBy("Enter")}
          >
            Review them
            <Key name="Enter" />
          </Link>
        )}
      </Actions>
    </div>
  )
}

// ---------- a merge suggestion ----------

function MergeDetail({ item, ...shared }: { item: InboxMerge } & Shared) {
  const queryClient = useQueryClient()
  const path = { case_id: item.case.id, suggestion_id: item.suggestion_id }
  const refresh = () => invalidateGraph(queryClient)
  const accept = useAnswer(acceptMergeSuggestionMutation(), "Merged", refresh)
  const reject = useAnswer(
    rejectMergeSuggestionMutation(),
    "Kept apart",
    refresh
  )
  const pending = accept.isPending || reject.isPending
  return (
    <div className="flex flex-col gap-3.5">
      <Heading
        title="Are these the same?"
        text={`${sentence(item.reason)}. Score ${item.score.toFixed(2)}.`}
      />
      <ul aria-label="The two entities" className="border-t">
        {[item.a, item.b].map((e) => (
          <li key={e.id} className="flex items-center gap-3 border-b py-2">
            <Link
              to="/cases/$caseId/graph"
              params={{ caseId: item.case.id }}
              search={{ root: e.id }}
              className="min-w-0 flex-1 break-words text-accent-foreground hover:underline"
            >
              {e.caption}
            </Link>
            <span className="shrink-0 text-sm text-muted-foreground">
              {schemaLabel(e.schema)}
            </span>
          </li>
        ))}
      </ul>
      <p className="text-sm text-text-secondary">
        A merge can be undone on the entity in the graph.
      </p>
      <CaseLink item={item} />
      <Actions {...shared}>
        <Button
          disabled={pending}
          onClick={() => accept.mutate({ path })}
          {...pressedBy("Y")}
        >
          Merge
          <Key name="Y" />
        </Button>
        <Button
          variant="outline"
          disabled={pending}
          onClick={() => reject.mutate({ path })}
          {...pressedBy("N")}
        >
          Keep apart
          <Key name="N" />
        </Button>
        <Link
          to="/cases/$caseId/graph"
          params={{ caseId: item.case.id }}
          search={{ root: item.a.id }}
          className={buttonVariants({ variant: "outline" })}
          {...pressedBy("Enter")}
        >
          Open in the graph
          <Key name="Enter" />
        </Link>
      </Actions>
    </div>
  )
}
