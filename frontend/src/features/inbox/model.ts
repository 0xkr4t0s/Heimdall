// The "Waiting for you" screen in words (UI-007): what each item asks, and what runs and ended.
// Pure helpers, unit-tested.
import type {
  InboxAbout,
  InboxAlerts,
  InboxEvidence,
  InboxFinishedJob,
  InboxInvestigation,
  InboxProposals,
} from "@/api/gen/types.gen"
import { schemaLabel } from "@/features/graph/model"
import { RECIPE_TITLE } from "@/features/recipes/model"
import { shortHash } from "@/lib/format"
import type { Inbox, WaitingItem } from "./use-inbox"
import { isLater, type Visit } from "./visit"

export type SourceTitle = (source: string) => string

/** The list as shown: what was put off goes to the end. */
export function inOrder(waiting: WaitingItem[], visit: Visit): WaitingItem[] {
  return [
    ...waiting.filter((w) => !isLater(visit, w)),
    ...waiting.filter((w) => isLater(visit, w)),
  ]
}

/** What to show after `id` is put off or dealt with: the next one down that isn't put off. */
export function nextAfter(
  items: WaitingItem[],
  id: string,
  visit: Visit
): WaitingItem | undefined {
  const at = items.findIndex((w) => w.id === id)
  const others = [...items.slice(at + 1), ...items.slice(0, Math.max(at, 0))]
  return others.find((w) => !isLater(visit, w))
}

// ---------- words ----------

export function count(n: number, one: string, many = plural(one)): string {
  return `${n.toLocaleString("en")} ${n === 1 ? one : many}`
}

function plural(word: string): string {
  if (/person$/i.test(word)) return word.replace(/erson$/, "eople")
  if (/[^aeiou]y$/i.test(word)) return `${word.slice(0, -1)}ies`
  return /(s|x|ch|sh)$/i.test(word) ? `${word}es` : `${word}s`
}

/** "Organization" → "organization", but "IP address" stays. */
function inSentence(words: string): string {
  return /^[A-Z][A-Z]/.test(words)
    ? words
    : words.charAt(0).toLowerCase() + words.slice(1)
}

export function sentence(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1)
}

export function listed(words: string[]): string {
  return words.length < 2
    ? (words[0] ?? "")
    : `${words.slice(0, -1).join(", ")} and ${words.at(-1)}`
}

/** "17 h": how long ago, in one unit. The exact time goes in the tooltip. */
export function ago(iso: string, now: string): string {
  const minutes = Math.floor((Date.parse(now) - Date.parse(iso)) / 60_000)
  if (!(minutes >= 1)) return "now"
  if (minutes < 60) return `${minutes} min`
  const hours = Math.floor(minutes / 60)
  return hours < 48 ? `${hours} h` : `${Math.floor(hours / 24)} d`
}

export function evidenceName(e: InboxEvidence): string {
  return e.name || shortHash(e.sha256)
}

/** What a job or run works on; empty when its input doesn't say. */
export function aboutText(about: InboxAbout): string {
  if (about.evidence) {
    const more = about.evidence_total - 1
    return `${evidenceName(about.evidence)}${more > 0 ? ` and ${more} more` : ""}`
  }
  return about.text ?? ""
}

export const recipeTitle = (recipe: string) => RECIPE_TITLE[recipe] ?? recipe

/** "Certificate search: port.example" */
export function workTitle(
  job: { recipe: string | null; adapters: string[]; about: InboxAbout },
  sourceTitle: SourceTitle
): string {
  const what =
    (job.recipe && RECIPE_TITLE[job.recipe]) ||
    job.adapters.map(sourceTitle).join(", ") ||
    "Job"
  const about = aboutText(job.about)
  return about ? `${what}: ${about}` : what
}

/** "1 user account, 2 addresses", the most first. */
export function proposedKinds(p: InboxProposals): string {
  return Object.entries(p.schemas)
    .sort(([a, n], [b, m]) => m - n || a.localeCompare(b))
    .map(([schema, n]) => count(n, inSentence(schemaLabel(schema))))
    .join(", ")
}

/** "3 places fit, led by South Quay" */
export function placesText(inv: InboxInvestigation): string {
  const n = inv.open_candidates
  if (n === 0) return inv.reason === "done" ? "no place fits" : "no place yet"
  const name = inv.leading?.label
  if (n === 1) return name ? `only ${name} fits` : "one place fits"
  return `${n.toLocaleString("en")} places fit${name ? `, led by ${name}` : ""}`
}

/** One of a goal or a text (AI-009), which has a screen of its own. */
export const isCaseInvestigation = (inv: { goal: string | null }) =>
  inv.goal !== null

/** What an investigation asks: its own title, or where its picture was taken. */
export function investigationTitle(inv: {
  goal: string | null
  title: string
  subject: InboxEvidence | null
}): string {
  return isCaseInvestigation(inv)
    ? inv.title
    : `Where was ${subjectName(inv)} taken?`
}

function subjectName(inv: {
  title: string
  subject: InboxEvidence | null
}): string {
  return inv.subject ? evidenceName(inv.subject) : inv.title
}

const USED_UP: Record<string, string> = {
  "budget.rounds": "It has used up its rounds",
  "budget.tool_calls": "It has used up its tool calls",
  "budget.input_tokens": "It has used up its input tokens",
  "budget.usd": "Its cost budget stopped it",
  "budget.minutes": "Its time budget stopped it",
}

/** The budgets of rounds, which the budget dialog raises. A conversation's money and time aren't there. */
const RAISABLE = ["budget.rounds", "budget.tool_calls", "budget.input_tokens"]

export const canRaise = (inv: InboxInvestigation) =>
  RAISABLE.includes(inv.reason ?? "")

export type Asks = {
  /** What the operator is asked to do. */
  title: string
  /** Why, or what was found so far. */
  detail: string
}

function describeCaseInvestigation(
  inv: InboxInvestigation,
  sourceTitle: SourceTitle
): Asks {
  const reason = inv.reason ?? ""
  const places = inv.open_candidates ? `: ${placesText(inv)}` : ""
  const calls = `${listed(inv.tools.map(sourceTitle)) || "A tool"}, ${count(inv.held_calls, "call")}. It waits for your answer`
  if (USED_UP[reason])
    return {
      title: `Decide if it may go on: ${inv.title}`,
      detail: `${USED_UP[reason]}${places}`,
    }
  switch (reason) {
    case "plan":
      return {
        title: `Read its plan: ${inv.title}`,
        detail: "Nothing is looked up until you approve it",
      }
    case "done":
      return {
        title: `Check what it found: ${inv.title}`,
        detail: `The agent finished${places}`,
      }
    case "step":
      return {
        title: `Let it take the next step: ${inv.title}`,
        detail: `It waits for you before it goes on${places}`,
      }
    case "outside_tools":
      return {
        title: `Decide if it may use outside tools: ${inv.title}`,
        detail: calls,
      }
    case "private_values":
      return {
        title: `Decide if it may send private details: ${inv.title}`,
        detail: calls,
      }
    case "round_failed":
      return {
        title: `Look at what stopped it: ${inv.title}`,
        detail: inv.detail ? sentence(inv.detail) : "The agent stopped",
      }
    default:
      return { title: `It waits for you: ${inv.title}`, detail: inv.detail }
  }
}

function describeInvestigation(
  inv: InboxInvestigation,
  sourceTitle: SourceTitle
): Asks {
  if (isCaseInvestigation(inv))
    return describeCaseInvestigation(inv, sourceTitle)
  const subject = subjectName(inv)
  const reason = inv.reason ?? ""
  if (USED_UP[reason])
    return {
      title: `Decide: may the agent go on with ${subject}?`,
      detail: `${USED_UP[reason]}: ${placesText(inv)}`,
    }
  switch (inv.reason) {
    case "done":
      return {
        title: inv.open_candidates
          ? `Check where ${subject} was taken`
          : `Decide how to go on with ${subject}`,
        detail: `The agent finished: ${placesText(inv)}`,
      }
    case "step":
      return {
        title: `Check the agent's round on ${subject}`,
        detail: `It waits for you before the next one: ${placesText(inv)}`,
      }
    case "outside_tools":
      return {
        title: `Decide: may the agent use outside tools on ${subject}?`,
        detail: `${listed(inv.tools.map(sourceTitle)) || "An outside tool"}, ${count(inv.held_calls, "call")}. It waits for your answer`,
      }
    case "private_values":
      return {
        title: `Decide: may the agent send private details of the case for ${subject}?`,
        detail: `${listed(inv.tools.map(sourceTitle)) || "A tool"}, ${count(inv.held_calls, "call")}. It waits for your answer`,
      }
    case "round_failed":
      return {
        title: `Look at a failed round on ${subject}`,
        detail: inv.detail ? sentence(inv.detail) : "The agent stopped",
      }
    default:
      return {
        title: `The agent waits for you on ${subject}`,
        detail: inv.detail,
      }
  }
}

const ALERT: Record<InboxAlerts["alert_kind"], string> = {
  changes: "Found by a monitor",
  monitor: "The monitor needs a look",
  integrity: "Stored evidence is damaged or missing",
  audit: "The record of what was done can't be trusted from there on",
  rule: "The rule needs a look",
  area: "Seen in an area you watch",
}

export function describe(item: WaitingItem, sourceTitle: SourceTitle): Asks {
  switch (item.kind) {
    case "run":
      return {
        title: `${sourceTitle(item.adapter)} needs a person`,
        detail: sentence(item.reason) || "It stopped and waits for you",
      }
    case "alerts":
      return {
        title: item.title,
        detail:
          item.alerts > 1
            ? `${ALERT[item.alert_kind]}, the newest of ${count(item.alerts, "alert")}`
            : ALERT[item.alert_kind],
      }
    case "recipe":
      return {
        title: `Choose from ${count(item.options, "image")} for ${aboutText(item.about) || recipeTitle(item.recipe)}`,
        detail: `${recipeTitle(item.recipe)}: ${item.prompt}`,
      }
    case "investigation":
      return describeInvestigation(item, sourceTitle)
    case "proposals":
      return {
        title: `Review ${count(item.proposal_ids.length, "proposal")} from ${aboutText(item.about) || sourceTitle(item.adapter)}`,
        detail: proposedKinds(item),
      }
    case "merge":
      return {
        title: `Decide: are ${item.a.caption} and ${item.b.caption} the same?`,
        detail: sentence(item.reason),
      }
  }
}

/** "4 things in 2 cases". Damaged evidence is about no single case. */
export function summary({ waiting, total }: Inbox): string {
  const cases = new Set(waiting.flatMap((w) => w.case?.id ?? [])).size
  const things = count(total, "thing")
  return cases ? `${things} in ${count(cases, "case")}` : things
}

export type Outcome = { text: string; failed: boolean }

export function outcome(job: InboxFinishedJob): Outcome {
  const results = job.results ? count(job.results, "result") : "No results"
  const [first] = job.failures
  switch (job.status) {
    case "succeeded":
      return { text: results, failed: false }
    case "cancelled":
      return { text: "Cancelled", failed: false }
    case "partial":
      return {
        text: `${results}, ${count(job.failures.length, "run")} failed`,
        failed: true,
      }
    case "failed": {
      const why = first?.error_message || first?.error_class
      return { text: why ? `Failed: ${why}` : "Failed", failed: true }
    }
  }
}
