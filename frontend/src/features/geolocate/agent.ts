// The agent's side of the Geolocate workspace (UI-006, GEO-011; docs/13-geolocation.md §4, §6, §11):
// what it is doing, why it waits, and what the operator may do next. Pure helpers, unit-tested.
import type {
  AgentState,
  InvestigationView,
  SessionBudgetView,
  ToolCall,
} from "@/api/gen/types.gen"
import { type WaitReason, formatLatLon, label } from "./model"

export const FINAL_STATUS = new Set(["confirmed", "closed"])

export type AgentAction = "run" | "next" | "pause" | "resume" | "cancel"

export type AgentControls = {
  /** What the header offers, the main one first. */
  actions: AgentAction[]
  /** Calls held for the one-time approval; answered in the prompt, not in the header. */
  held: ToolCall[]
  /** Calls held for what they would send of the case; answered in their own prompt. */
  privateCalls: HeldCall[]
}

/** Something of the case that a call would send out (AI-013). */
export type PrivateValue = {
  kind: "name" | "address" | "contact" | "number" | "note" | "evidence"
  value: string
  field: string
}

/** The recorded API doesn't know what a call is held for. */
export type HeldCall = ToolCall & { private?: PrivateValue[] }

export function heldCalls(agent: AgentState | undefined): ToolCall[] {
  return (agent?.calls ?? []).filter((c) => c.state === "held")
}

export function runningCalls(agent: AgentState | undefined): ToolCall[] {
  return (agent?.calls ?? []).filter((c) => c.state === "running")
}

/** The controls that the runtime would accept now (13 §4); anything else would be a 409. */
export function agentControls(inv: InvestigationView): AgentControls {
  const agent = inv.agent
  if (FINAL_STATUS.has(inv.status))
    return { actions: [], held: [], privateCalls: [] }
  const phase = agent?.phase ?? "idle"
  const paused = agent?.paused ?? false
  // The approval is asked for first; a call may still wait for what it sends after it.
  const calls: HeldCall[] = heldCalls(agent)
  const asks = (c: HeldCall) =>
    agent?.outside_tools === "ask" && (c.outside || !c.private?.length)
  const held = calls.filter(asks)
  // After a pause the runtime asks again.
  const privateCalls = paused
    ? []
    : calls.filter((c) => !asks(c) && c.private?.length)
  const busy = phase === "round" || runningCalls(agent).length > 0
  const actions: AgentAction[] = []
  // Going on would decline the held calls, so that choice belongs to the prompt that names them.
  if (held.length === 0 && privateCalls.length === 0) {
    if (paused) actions.push("resume")
    else if (!busy && inv.mode === "autopilot")
      actions.push(inv.status === "waiting" ? "resume" : "run")
    if (!busy) actions.push("next")
  }
  if (phase !== "idle" && !paused && inv.status !== "waiting")
    actions.push("pause")
  if (phase !== "idle") actions.push("cancel")
  return { actions, held, privateCalls }
}

/** Something the agent started is still going, so the investigation will change by itself. */
export function agentBusy(inv: InvestigationView | undefined): boolean {
  if (!inv?.agent || FINAL_STATUS.has(inv.status)) return false
  return (
    runningCalls(inv.agent).length > 0 ||
    ((inv.agent.phase ?? "idle") !== "idle" && inv.status !== "waiting")
  )
}

export function toolName(
  tool: string,
  titles: Record<string, string> = {}
): string {
  return titles[tool] ?? label(tool)
}

export type AgentLine = {
  tone: "neutral" | "ai" | "warning"
  text: string
  /** The budget line that ran out, when raising it is what lets the agent go on. */
  budget?: boolean
}

/** One sentence on what the agent is doing, or what it waits for; null when it has never run. */
export function agentLine(
  inv: InvestigationView,
  titles: Record<string, string> = {}
): AgentLine | null {
  const agent = inv.agent
  if (!agent || FINAL_STATUS.has(inv.status)) return null
  const round = agent.round ?? 0
  const wait = agent.wait
  if (wait) {
    const detail = wait.detail?.trim()
    switch (wait.reason as WaitReason) {
      case "done":
        return {
          tone: "neutral",
          text: `The agent has finished: ${detail || "its shortlist is ready"}`,
        }
      case "step":
        return {
          tone: "neutral",
          text: `Round ${round} is done. Check it, then start the next one.`,
        }
      case "paused":
        return { tone: "neutral", text: "Paused. Nothing new starts." }
      case "outside_tools":
        return {
          tone: "warning",
          text: "Waiting for your answer on outside tools.",
        }
      case "private_values":
        return {
          tone: "warning",
          text: "Waiting for your answer: a call would send private details of the case.",
        }
      case "budget.rounds":
      case "budget.tool_calls":
      case "budget.input_tokens":
        return {
          tone: "warning",
          budget: true,
          text: `Out of budget${detail ? `: ${detail}` : ""}. Raise it to go on.`,
        }
      case "budget.usd":
      case "budget.minutes":
        // A model without a price stops here too, and no budget helps that.
        return detail?.startsWith("no price")
          ? { tone: "warning", text: `Stopped: ${detail}.` }
          : {
              tone: "warning",
              budget: true,
              text: `Out of budget${detail ? `: ${detail}` : ""}. Raise it to go on.`,
            }
      case "round_failed":
        return {
          tone: "warning",
          text: `Round ${round} didn't finish${detail ? `: ${detail}` : "."}`,
        }
      default:
        return {
          tone: "neutral",
          text: detail || `Waiting (${label(String(wait.reason))}).`,
        }
    }
  }
  const pausing = agent.paused ? " It pauses after this." : ""
  if (agent.phase === "round")
    return { tone: "ai", text: `Round ${round} is running.${pausing}` }
  const running = runningCalls(agent)
  if (running.length) {
    const names = [...new Set(running.map((c) => toolName(c.tool, titles)))]
    return {
      tone: "ai",
      text: `Round ${round} is waiting for ${names.join(", ")}.${pausing}`,
    }
  }
  return null
}

const SHA256 = /^[0-9a-f]{64}$/

/** What a tool call was given, as short "name: value" parts. Hashes are named, not spelled out. */
export function describeInput(input: Record<string, unknown>): string[] {
  const rest = { ...input }
  const out: string[] = []
  for (const [lat, lon] of [
    ["lat", "lon"],
    ["latitude", "longitude"],
  ]) {
    const [y, x] = [rest[lat], rest[lon]]
    if (typeof y !== "number" || typeof x !== "number") continue
    out.push(`at ${formatLatLon([x, y])}`)
    delete rest[lat]
    delete rest[lon]
  }
  for (const [key, value] of Object.entries(rest)) {
    if (value === null || value === undefined || value === "") continue
    const name = key.replaceAll("_", " ")
    if (typeof value === "string" && SHA256.test(value))
      out.push(
        `${name.replace(/ ?sha256$/, "") || "evidence"} ${value.slice(0, 8)}…`
      )
    else {
      const text = typeof value === "string" ? value : JSON.stringify(value)
      out.push(
        `${name}: ${text.length > 160 ? `${text.slice(0, 160)}…` : text}`
      )
    }
  }
  return out
}

/** The evidence a tool call was handed, so the prompt can show the picture that would leave. */
export function inputEvidence(input: Record<string, unknown>): string[] {
  const found = new Set<string>()
  const walk = (v: unknown) => {
    if (typeof v === "string" && SHA256.test(v)) found.add(v)
    else if (Array.isArray(v)) v.forEach(walk)
    else if (v && typeof v === "object") Object.values(v).forEach(walk)
  }
  walk(input)
  return [...found]
}

/** Jobs whose event streams carry changes: the ones running now first, then the trail's newest. */
export function liveJobIds(
  agent: AgentState | undefined,
  trail: string[],
  limit = 6
): string[] {
  const now = [
    agent?.phase === "round" ? agent.round_job_id : null,
    ...runningCalls(agent).map((c) => c.job_id),
  ].filter((id): id is string => Boolean(id))
  return [...new Set([...now, ...trail])].slice(0, limit)
}

// ---------- budget ----------

export const BUDGET_FIELDS = [
  { key: "max_rounds", used: "rounds", name: "Rounds", min: 1, max: 100 },
  {
    key: "max_tool_calls",
    used: "tool_calls",
    name: "Tool calls",
    min: 0,
    max: 500,
  },
  {
    key: "max_input_tokens",
    used: "input_tokens",
    name: "Input tokens",
    min: 1_000,
    max: 20_000_000,
  },
] as const

export type BudgetKey = (typeof BUDGET_FIELDS)[number]["key"]

/** Whole numbers typed into the budget form ("400,000" is fine); null for anything else. */
export function parseCount(text: string): number | null {
  const plain = text.trim().replaceAll(/[,\s]/g, "")
  return /^\d{1,10}$/.test(plain) ? Number(plain) : null
}

/** An amount typed as "7.50", "$7.50" or "1,000"; null for anything else. */
export function parseDollars(text: string): number | null {
  const plain = text.trim().replace(/^\$/, "").replaceAll(/[,\s]/g, "")
  return /^\d{1,6}(\.\d{1,2})?$/.test(plain) ? Number(plain) : null
}

export const dollars = new Intl.NumberFormat("en-US", {
  style: "currency",
  currency: "USD",
})

/** What an investigation that runs as one conversation has used of its budget (AI-012). */
export function sessionBudgetFacts(budget: SessionBudgetView) {
  const minutes = Math.floor(budget.used_minutes).toLocaleString("en")
  const spent = dollars.format(budget.used_usd)
  return [
    {
      name: "Spent",
      used: spent,
      line: `${spent} of ${dollars.format(budget.max_usd)}`,
    },
    {
      name: "Minutes",
      used: minutes,
      line: `${minutes} of ${budget.max_minutes.toLocaleString("en")}`,
    },
  ]
}
