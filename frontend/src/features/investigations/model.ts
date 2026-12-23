// The run view of a case investigation (AI-009, GEO-026; docs/13-geolocation.md §4.8): its trail as
// something to read, what of the case left the machine, and what the operator may do next. Pure
// helpers, unit-tested.
import type {
  CandidateView,
  CaseInvestigationView,
  ClueView,
  InvestigationPlan,
  InvestigationPlanStep,
  InvestigationView,
  ProposalOut,
  StepView,
} from "@/api/gen/types.gen"
import {
  agentControls,
  agentLine,
  describeInput,
  FINAL_STATUS,
  inputEvidence,
  type AgentAction,
  type AgentLine,
} from "@/features/geolocate/agent"
import {
  stepEvidence,
  statusText,
  type StepEvidence,
} from "@/features/geolocate/model"
import { count, sentence } from "@/features/inbox/model"

/** An investigation as the shared routes answer it. The recorded API leaves out what only one of a
 * goal or a text has. */
export function caseInvestigation(
  inv: InvestigationView
): CaseInvestigationView | null {
  const goal = (inv as Partial<CaseInvestigationView>).goal
  return typeof goal === "string" ? (inv as CaseInvestigationView) : null
}

const str = (v: unknown): string => (typeof v === "string" ? v.trim() : "")
const records = (v: unknown): Record<string, unknown>[] =>
  Array.isArray(v)
    ? v.filter(
        (x): x is Record<string, unknown> => typeof x === "object" && x !== null
      )
    : []
const record = (v: unknown): Record<string, unknown> => records([v])[0] ?? {}

// ---------- what it does and waits for ----------

/** The plan that waits for the operator. */
export function planToDecide(
  inv: CaseInvestigationView
): InvestigationPlan | null {
  return waitReason(inv) === "plan" ? (inv.agent.proposed_plan ?? null) : null
}

/** The recorded API doesn't list every reason. */
export function waitReason(inv: CaseInvestigationView): string | null {
  return inv.status === "waiting" ? (inv.agent.wait?.reason ?? null) : null
}

const WAITS: Record<string, string> = {
  plan: "Read its plan",
  done: "Finished",
  step: "Waits for your go",
  round_failed: "Stopped by an error",
}

/** The status in words, which speak of steps and not of rounds. */
export function caseStatusText(
  inv: Pick<InvestigationView, "status" | "agent">
): string {
  const reason = inv.status === "waiting" ? inv.agent?.wait?.reason : null
  return (reason && WAITS[reason]) || statusText(inv)
}

/** What the operator may do: at most one way to go on, then pause and stop. */
export function runActions(inv: CaseInvestigationView): AgentAction[] {
  const { actions } = agentControls(inv)
  // The plan is answered in its own panel; going on is refused until then.
  if (waitReason(inv) === "plan") return actions.filter((a) => a === "cancel")
  const goOn = actions.find((a) => a !== "pause" && a !== "cancel")
  return actions.filter((a) => a === goOn || a === "pause" || a === "cancel")
}

/** One sentence on what it does or waits for; null when nothing has started or it is over. */
export function runLine(
  inv: CaseInvestigationView,
  toolTitles: Record<string, string>
): AgentLine | null {
  const agent = inv.agent
  if (FINAL_STATUS.has(inv.status)) return null
  switch (waitReason(inv)) {
    case "plan":
      return { tone: "warning", text: "It waits for your answer on its plan." }
    case "done":
      return {
        tone: "neutral",
        text: "It has finished. What it found is yours to decide on.",
      }
    case "step":
      return {
        tone: "neutral",
        text: "It has done a step and waits for you before the next.",
      }
    case "round_failed": {
      const why = agent.wait?.detail?.trim()
      return {
        tone: "warning",
        text: why ? `It stopped: ${why}` : "It stopped after an error.",
      }
    }
    case null:
      break
    default:
      return agentLine(inv, toolTitles)
  }
  const after = agent.paused ? " It pauses after this." : ""
  if (agent.phase === "round")
    return { tone: "ai", text: `It is thinking.${after}` }
  const running = (agent.calls ?? []).filter((c) => c.state === "running")
  if (!running.length) return null
  const names = [...new Set(running.map((c) => toolTitles[c.tool] ?? c.tool))]
  return { tone: "ai", text: `It waits for ${names.join(", ")}.${after}` }
}

// ---------- the plan ----------

export type PlanProgress = "running" | "used" | "open"

/** How far a step is, as its tool's calls tell. Steps with the same tool can't be told apart. */
export function planProgress(
  step: InvestigationPlanStep,
  lookups: Lookup[]
): { state: PlanProgress; text: string } {
  const own = lookups.filter(
    (l) => l.tool === step.tool && l.state !== "refused"
  )
  const running = own.filter((l) => l.state === "running").length
  const failed = own.filter((l) => l.state === "failed").length
  if (!own.length) return { state: "open", text: "Not used yet" }
  return {
    state: running ? "running" : "used",
    text: [
      count(own.length, "lookup"),
      running ? `${running} running` : null,
      failed ? `${failed} failed` : null,
    ]
      .filter(Boolean)
      .join(", "),
  }
}

// ---------- the trail, to read ----------

export type LookupState =
  "running" | "succeeded" | "failed" | "cancelled" | "refused"

/** One call of a tool that runs as a job. */
export type Lookup = {
  id: string
  tool: string
  input: Record<string, unknown>
  reason: string
  state: LookupState
  /** It was started, so what it asks may have gone out. */
  started: boolean
  /** What came of it, in words. */
  outcome: string
  evidence: StepEvidence[]
  jobId: string | null
  /** Texts that were kept from the agent, because they tell it what to do (AI-013). */
  withheld: number
}

/** The agent looked at something the case has. */
export type Look = { text: string; detail: string }

export type Finding =
  | { kind: "proposal"; id: string; at: string; proposal: ProposalOut }
  | { kind: "place"; id: string; at: string; place: CandidateView }
  | { kind: "hint"; id: string; at: string; hint: ClueView }

export type Entry = {
  id: string
  at: string
  who: "agent" | "operator" | "runtime"
  text: string
  detail?: string
  failed?: boolean
  lookups: Lookup[]
  looks: Look[]
  findings: Finding[]
}

const LOOKS: Record<string, (input: Record<string, unknown>) => Look> = {
  evidence_list: () => ({ text: "Listed the case's evidence", detail: "" }),
  evidence_view: (input) => ({
    text: "Looked at a picture",
    detail: describeInput(input).join(" · "),
  }),
  evidence_read: (input) => ({
    text: `Read ${str(input.evidence) || "an item"}`,
    detail: str(input.question),
  }),
  case_search: (input) => ({
    text: "Searched the case",
    detail: str(input.words),
  }),
}

/** The operator's part of the trail; what isn't here is said where it shows. */
function operatorText(p: Record<string, unknown>): string | null {
  switch (p.action) {
    case "open":
      return "You opened the investigation"
    case "agent.start":
      return "You started it"
    case "agent.next":
    case "agent.resume":
      return p.outside_tools === "declined"
        ? "You let it go on without outside tools"
        : p.not_sent
          ? "You let it go on without sending the private details"
          : "You let it go on"
    case "agent.pause":
      return "You paused it"
    case "agent.cancel":
      return "You stopped it"
    case "plan.approve": {
      const out = Array.isArray(p.left_out) ? p.left_out.length : 0
      return `You approved the plan${out ? `, without ${count(out, "step")}` : ""}`
    }
    case "plan.send_back":
      return "You sent the plan back"
    case "feedback":
      return "You told it"
    case "session.budget":
      return "You changed the budget"
    case "session.end":
      return "You ended the conversation; it starts afresh"
    case "outside_tools.allow":
      return "You allowed outside tools"
    case "outside_tools.withdraw":
      return "You withdrew outside tools"
    case "private.release":
      return "You let private details of the case go out"
    case "candidate.confirm":
      return "You confirmed a place"
    case "candidate.reject":
      return "You rejected a place"
    case "clue.accept":
      return "You accepted a hint"
    case "clue.reject":
      return "You rejected a hint"
    case "update":
      return p.status === "closed"
        ? "You closed the investigation"
        : p.status === "open"
          ? "You reopened the investigation"
          : "You changed the investigation"
    default:
      return null
  }
}

/** What stopped it. That it waits is said above the list, and what was read stands at its lookup. */
function runtimeEntry(
  p: Record<string, unknown>
): Pick<Entry, "text" | "detail" | "failed"> | null {
  switch (p.event) {
    case "round_failed":
      return { text: "A step failed", detail: str(p.error), failed: true }
    case "stopped":
      return { text: "It stopped", detail: str(p.reason) }
    case "session_ended":
      return {
        text: "The conversation ended; the next step starts a new one",
        detail: str(p.detail),
      }
    default:
      return null
  }
}

const RESULT_STATES = new Set(["succeeded", "failed", "cancelled", "refused"])

function resultOf(
  step: StepView
): Pick<Lookup, "state" | "outcome" | "evidence"> {
  const p = step.payload
  const state = (
    RESULT_STATES.has(str(p.status)) ? p.status : "succeeded"
  ) as LookupState
  const total = typeof p.results_total === "number" ? p.results_total : 0
  const said = str(p.summary)
  const why = str(p.detail)
  return {
    state,
    outcome:
      state === "succeeded"
        ? said || (total ? count(total, "result") : "Nothing found")
        : state === "failed"
          ? `Failed${why ? `: ${why}` : ""}`
          : state === "cancelled"
            ? "Cancelled"
            : `Not run${why ? `: ${why}` : ""}`,
    evidence: stepEvidence(step),
  }
}

/**
 * The investigation, newest first: what the agent said, the lookups it made then, and what it
 * proposed until it spoke again. What only the runtime needs to know is left out.
 */
export function readTrail(steps: StepView[], findings: Finding[]): Entry[] {
  const entries: Entry[] = []
  const calls = new Map<string, Lookup>()
  let current: Entry | null = null
  const add = (
    step: StepView,
    who: Entry["who"],
    rest: Pick<Entry, "text" | "detail" | "failed">
  ): Entry => {
    const entry: Entry = {
      id: `step:${step.seq}`,
      at: step.ts,
      who,
      ...rest,
      lookups: [],
      looks: [],
      findings: [],
    }
    entries.push(entry)
    return entry
  }
  const lookup = (step: StepView): Lookup => {
    const p = step.payload
    const id = str(p.call_id) || `step:${step.seq}`
    const known = calls.get(id)
    if (known) return known
    const made: Lookup = {
      id,
      tool: str(p.tool) || str(p.adapter) || "tool",
      input: record(p.input),
      reason: str(p.reason),
      state: "running",
      started: false,
      outcome: "",
      evidence: [],
      jobId: step.job_id ?? (str(p.job_id) || null),
      withheld: 0,
    }
    calls.set(id, made)
    // The steps before may not be loaded, and then it stands on its own.
    current ??= add(step, "agent", { text: "" })
    current.lookups.push(made)
    return made
  }

  for (const step of steps) {
    const p = step.payload
    switch (step.kind) {
      case "round": {
        const made = records(p.tool_calls)
        const reason = made.map((c) => str(c.reason)).find(Boolean)
        current = add(step, "agent", { text: str(p.reasoning) || reason || "" })
        current.looks = made.flatMap((c) => {
          const look = LOOKS[str(c.tool)]
          return look ? [look(record(c.input))] : []
        })
        break
      }
      case "tool_call":
        lookup(step).started = true
        break
      case "tool_result": {
        const own = lookup(step)
        Object.assign(own, resultOf(step))
        own.jobId ??= step.job_id ?? (str(p.job_id) || null)
        if (own.state !== "refused") own.started = true
        break
      }
      case "operator": {
        const text = operatorText(p)
        // The goal stands at the top of the screen.
        const detail =
          p.action === "open" ? "" : str(p.text) || str(p.reason) || undefined
        if (text) add(step, "operator", { text, detail })
        break
      }
      case "runtime": {
        if (p.event === "outside_read") {
          const own = calls.get(str(p.call_id))
          if (own) own.withheld += Number(p.withheld ?? 0)
          if (own && p.failed)
            own.outcome =
              "What it found couldn't be read, so the agent got none of it"
          break
        }
        const said = runtimeEntry(p)
        if (said) add(step, "runtime", said)
        break
      }
    }
  }

  const spoken = entries.filter((e) => e.who === "agent")
  for (const finding of [...findings].sort((a, b) =>
    a.at.localeCompare(b.at)
  )) {
    const at = Date.parse(finding.at)
    const said = spoken.findLast((e) => Date.parse(e.at) <= at)
    if (said) said.findings.push(finding)
    else
      entries.push({
        id: `found:${finding.id}`,
        at: finding.at,
        who: "agent",
        text: "",
        lookups: [],
        looks: [],
        findings: [finding],
      })
  }
  return entries
    .filter(
      (e) => e.text || e.lookups.length || e.looks.length || e.findings.length
    )
    .sort((a, b) => Date.parse(b.at) - Date.parse(a.at) || byStep(b, a))
}

const byStep = (a: Entry, b: Entry) =>
  Number(a.id.split(":")[1]) - Number(b.id.split(":")[1]) || 0

export function allLookups(entries: Entry[]): Lookup[] {
  return entries.flatMap((e) => e.lookups)
}

/** "4 lookups on Certificate search, 1 failed": one line for all that an entry looked up. */
export function foldedText(
  { lookups, looks }: Pick<Entry, "lookups" | "looks">,
  toolName: (tool: string) => string
): string {
  const of = (state: LookupState) =>
    lookups.filter((l) => l.state === state).length
  const [running, failed, refused] = [
    of("running"),
    of("failed"),
    of("refused"),
  ]
  const tools = new Set(lookups.map((l) => l.tool))
  const parts: string[] = []
  if (lookups.length && running === lookups.length)
    parts.push(`${count(running, "lookup")} running`)
  else if (lookups.length)
    parts.push(
      [
        `${count(lookups.length, "lookup")}${tools.size === 1 ? ` on ${toolName(lookups[0].tool)}` : ""}`,
        running ? `${running} running` : null,
        failed ? `${failed} failed` : null,
        refused ? `${refused} not run` : null,
      ]
        .filter(Boolean)
        .join(", ")
    )
  if (looks.length) parts.push(`${count(looks.length, "look")} into the case`)
  return parts.join(" and ")
}

// ---------- what it found ----------

/** The runs of this investigation, which its proposals name. */
export function runIds(steps: StepView[]): Set<string> {
  return new Set(
    steps.flatMap((s) =>
      [s.run_id, str(s.payload.run_id)].filter((id): id is string =>
        Boolean(id)
      )
    )
  )
}

export function findingsOf(
  proposals: ProposalOut[],
  places: CandidateView[],
  hints: ClueView[]
): Finding[] {
  return [
    ...proposals.map((p): Finding => ({
      kind: "proposal",
      id: p.id,
      at: p.created_at,
      proposal: p,
    })),
    ...places.map((p): Finding => ({
      kind: "place",
      id: p.id,
      at: p.created_at,
      place: p,
    })),
    // That a text names a place is said on the place itself.
    ...hints
      .filter((h) => !str(h.value.place))
      .map((h): Finding => ({
        kind: "hint",
        id: h.id,
        at: h.created_at,
        hint: h,
      })),
  ]
}

export type Decision = "accepted" | "rejected"

export function isOpen(
  finding: Finding,
  decided: ReadonlyMap<string, { how: Decision }>
): boolean {
  switch (finding.kind) {
    case "proposal":
      return !decided.has(finding.id)
    case "place":
      return finding.place.status === "proposed"
    case "hint":
      return finding.hint.status === "proposed"
  }
}

/**
 * The decisions that still hold. A proposal is all that one run says of one thing, so while that run
 * goes on it can say more of a thing that was decided on, and then that is open under the same id.
 */
export function stillDecided<
  D extends { proposal: Pick<ProposalOut, "statements"> },
>(decided: ReadonlyMap<string, D>, open: ProposalOut[]): Map<string, D> {
  const still = new Map(decided)
  for (const p of open) {
    const seen = decided.get(p.id)?.proposal.statements.map((st) => st.id)
    if (seen && p.statements.some((st) => !seen.includes(st.id)))
      still.delete(p.id)
  }
  return still
}

/**
 * What accepting a proposal accepts with it: the server brings along the things its links point at,
 * as long as the same run proposed them and the graph doesn't have them.
 */
export function acceptedWith(
  proposal: ProposalOut,
  open: ProposalOut[]
): ProposalOut[] {
  const all = new Map(open.map((p) => [p.id, p]))
  const taken = new Map([[proposal.id, proposal]])
  const next = [proposal]
  for (let p = next.pop(); p; p = next.pop())
    for (const st of p.statements) {
      if (st.prop_type !== "entity") continue
      const other = all.get(`${p.run_id}.${st.value}`)
      if (!other || other.entity_live || taken.has(other.id)) continue
      taken.set(other.id, other)
      next.push(other)
    }
  return [...taken.values()]
}

export type Named = { quote: string; sha256: string | null }

/** The words that name a place, from the clue that came with it. */
export function namedBy(place: CandidateView, hints: ClueView[]): Named | null {
  for (const id of place.supports) {
    const hint = hints.find((h) => h.id === id)
    const quote = str(hint?.value.quote)
    if (hint && quote) return { quote, sha256: hint.evidence_sha256 }
  }
  return null
}

// ---------- what left the machine ----------

export type Service = {
  tool: string
  calls: number
  /** What was asked, each once. */
  asked: string[]
}

export type Sent = {
  services: Service[]
  /** Tools that ran on this machine. */
  local: string[]
  /** Files of the case that were handed to a service. */
  files: string[]
  /** The model's answers. */
  answers: number
  /** Pictures the model was shown. */
  pictures: number
  /** Items the model was given the text of. */
  texts: number
}

/** Whether a tool's input leaves the machine, as each plan that the trail holds said. */
function leaving(
  steps: StepView[],
  approved: InvestigationPlan | undefined
): Map<string, boolean> {
  const plans = steps.flatMap((s) =>
    s.kind === "runtime" ? [record(s.payload.plan)] : []
  )
  const known = new Map<string, boolean>()
  for (const step of [
    ...plans.flatMap((p) => records(p.steps)),
    ...(approved?.steps ?? []),
  ])
    if (typeof step.leaves === "boolean")
      known.set(str(step.tool), step.leaves || step.outside === true)
  return known
}

/** What the trail holds of what was sent. A tool nobody knows better of counts as one that sends. */
export function whatLeft(
  steps: StepView[],
  lookups: Lookup[],
  approved: InvestigationPlan | undefined
): Sent {
  const leaves = leaving(steps, approved)
  const services = new Map<string, Service>()
  const local = new Set<string>()
  const files = new Set<string>()
  for (const l of [...lookups].reverse()) {
    if (!l.started) continue
    if (leaves.get(l.tool) === false) {
      local.add(l.tool)
      continue
    }
    const service = services.get(l.tool) ?? {
      tool: l.tool,
      calls: 0,
      asked: [],
    }
    services.set(l.tool, service)
    service.calls += 1
    const asked = describeInput(l.input).join(" · ")
    if (asked && !service.asked.includes(asked)) service.asked.push(asked)
    for (const sha of inputEvidence(l.input)) files.add(sha)
  }
  const rounds = steps.filter((s) => s.kind === "round")
  const calls = rounds.flatMap((s) => records(s.payload.tool_calls))
  const items = (tool: string) =>
    new Set(
      calls
        .filter((c) => c.tool === tool)
        .map((c) => str(record(c.input).evidence) || JSON.stringify(c.input))
    ).size
  return {
    services: [...services.values()].sort((a, b) => b.calls - a.calls),
    local: [...local],
    files: [...files],
    answers: rounds.length,
    pictures: items("evidence_view"),
    texts: items("evidence_read"),
  }
}

/** "Your goal, your notes, 3 texts and 2 pictures of the case, and what the lookups found" */
export function modelGot(sent: Sent): string {
  const items = [
    sent.texts ? count(sent.texts, "text") : null,
    sent.pictures ? count(sent.pictures, "picture") : null,
  ].filter(Boolean)
  return `Your goal and notes${items.length ? `, ${items.join(" and ")} of the case` : ""}, and what it was told of the case and the lookups`
}

/** "birthDate" as "Birth date". */
export function propertyName(prop: string): string {
  return sentence(prop.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase())
}
