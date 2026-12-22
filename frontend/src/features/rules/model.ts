import type { QueryClient } from "@tanstack/react-query"

import {
  listRuleStartsQueryKey,
  listRulesQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  AlertOut,
  MonitorKind,
  MonitorOut,
  RecipeOut,
  RuleKindsOut,
  RuleOut,
  RuleStartOut,
} from "@/api/gen/types.gen"
import { dollars } from "@/features/geolocate/agent"
import { changesOf, type Change } from "@/features/monitors/model"
import { RECIPE_TITLE } from "@/features/recipes/model"

// CORE-016: what a rule listens to, takes and starts, in words. Pure helpers, unit-tested.

export type ChangeKind = Change["change"]
export const CHANGE_KINDS: ChangeKind[] = ["new", "changed", "gone"]

/** What a new rule may use until the operator says otherwise. */
export const DEFAULT_LIMITS = { run: "1", starts: "5", day: "5" }
/** The agent uses $1.50 to $1.70 a photo with the default model: less would stop most halfway. */
export const AGENT_LIMITS = { run: "2", starts: "5", day: "10" }

/** The geolocation agent's one field, and where it comes from (`rules::SUBJECT`, `rules::values`). */
export const SUBJECT = "subject_sha256"
export const PHOTO = "photo_sha256"

// ---------- what a rule listens to ----------

/** The kinds of change these monitors can report; all of them when that isn't known. */
export function changesOffered(kinds: MonitorKind[]): ChangeKind[] {
  const offered = CHANGE_KINDS.filter((c) => kinds.some((k) => k[c]))
  return offered.length ? offered : CHANGE_KINDS
}

/** "New pages": `nouns` are what the monitor finds. */
export function changeText(change: ChangeKind, nouns = "results"): string {
  return {
    new: `New ${nouns}`,
    changed: `Changed ${nouns}`,
    gone: `${nouns.charAt(0).toUpperCase()}${nouns.slice(1)} that are gone`,
  }[change]
}

const FINDS: Record<ChangeKind, string> = {
  new: "finds something new",
  changed: "sees a change",
  gone: "misses something it knew",
}

/** "When Harbour news finds something new" */
export function whenText(rule: RuleOut): string {
  const who = rule.monitor_id
    ? (rule.monitor_name ?? "its monitor")
    : "any monitor of the case"
  return `When ${who} ${rule.changes.map((c) => FINDS[c]).join(" or ")}`
}

// ---------- what it takes from an alert ----------

/** Fields whose own name says little. */
const FIELD: Record<string, string> = {
  ldh_name: "domain name",
  canonical_url: "web address without tracking parts",
  source_url: "source's address",
  acquired_at: "time",
}
const fieldText = (field: string) => FIELD[field] ?? field.replaceAll("_", " ")

export function sourceText(source: string): string {
  const fixed: Record<string, string> = {
    title: "Its title",
    url: "Its web address",
    host: "The site in its web address",
    evidence_sha256: "The file saved from it",
    [PHOTO]: "Its first new photo",
  }
  if (fixed[source]) return fixed[source]
  if (source.startsWith("values."))
    return `Its ${fieldText(source.slice("values.".length))}`
  return `The monitor's own ${fieldText(source.slice("input.".length))}`
}

const inSentence = (words: string) =>
  words.charAt(0).toLowerCase() + words.slice(1)

/** What can be taken from the alerts of one monitor, or of any monitor of the case. */
export function sourcesFor(
  kinds: RuleKindsOut,
  monitor: MonitorOut | undefined
): string[] {
  const values = kinds.values
    .filter((v) => !monitor || v.adapter === monitor.adapter)
    .flatMap((v) => v.fields.map((f) => `values.${f}`))
  // Another monitor's input has other fields.
  const input = Object.entries(monitor?.input ?? {})
    .filter(([, v]) => typeof v === "string" && v.trim() !== "")
    .map(([f]) => `input.${f}`)
  return [...new Set([...kinds.sources, ...values, ...input])]
}

/** The sources that can fill this field: a file's hash fills nothing but a field for one. */
export function sourcesOfField(field: string, sources: string[]): string[] {
  const isHash = (name: string) => name.endsWith("sha256")
  return sources.filter((s) => isHash(s) === isHash(field))
}

const text = (value: unknown): string | null =>
  typeof value === "string" && value.trim() !== "" ? value.trim() : null

/** What the server would take from this change (`rules::values` in heimdall-monitors). */
export function readSource(
  source: string,
  change: Change,
  monitorInput: Record<string, unknown> = {}
): string | null {
  switch (source) {
    case "title":
      return text(change.title)
    case "url":
      return text(change.url)
    case "evidence_sha256":
      return text(change.evidence_sha256)
    case PHOTO:
      return text(change.photos?.[0])
    case "host":
      return change.url && URL.canParse(change.url)
        ? text(new URL(change.url).hostname)
        : null
  }
  const [from, field] = [
    source.slice(0, source.indexOf(".")),
    source.slice(source.indexOf(".") + 1),
  ]
  return from === "values"
    ? text(change.values?.[field])
    : text(monitorInput[field])
}

/** The change of an alert a rule would start on: the first of its kinds that has every value. */
export function changeTaken(
  alert: AlertOut,
  kinds: ChangeKind[],
  sources: string[],
  monitorInput?: Record<string, unknown>
): Change | undefined {
  return changesOf(alert).find(
    (c) =>
      kinds.includes(c.change) &&
      sources.every((s) => readSource(s, c, monitorInput) !== null)
  )
}

/** Where a field usually comes from, the best first. */
const USUAL: Record<string, string[]> = {
  domain: ["values.ldh_name", "host"],
  url: ["url"],
  taken_at: ["values.acquired_at"],
}

/** The first text field gets its usual source, the others none: a recipe that has several takes one. */
export function usualTake(
  fields: string[],
  sources: string[]
): Record<string, string> {
  for (const field of fields) {
    const usual = [`values.${field}`, ...(USUAL[field] ?? []), `input.${field}`]
    const source = usual.find((s) => sources.includes(s))
    if (source) return { [field]: source }
  }
  return {}
}

/** The recipe to offer first: one that takes what identifies these results, else the first. */
export function usualRecipe(
  recipes: RecipeOut[],
  sources: string[]
): RecipeOut | undefined {
  return (
    recipes.find((r) =>
      Object.values(usualTake(textFields(r.input_schema), sources)).some((s) =>
        s.startsWith("values.")
      )
    ) ?? recipes[0]
  )
}

type Property = { type?: string; enum?: unknown[]; anyOf?: Property[] }

/** The fields of a recipe's form that hold text, which are those an alert can fill. */
export function textFields(schema: Record<string, unknown>): string[] {
  const isText = (p: Property) => p.type === "string" && !p.enum
  return Object.entries((schema.properties ?? {}) as Record<string, Property>)
    .filter(([, p]) => isText(p) || p.anyOf?.some(isText))
    .map(([name]) => name)
}

/** The same form without these fields. */
export function withoutFields(
  schema: Record<string, unknown>,
  names: string[]
): Record<string, unknown> {
  const properties = Object.entries(schema.properties ?? {}).filter(
    ([name]) => !names.includes(name)
  )
  return { ...schema, properties: Object.fromEntries(properties) }
}

// ---------- what it starts ----------

export function actionTitle(rule: Pick<RuleOut, "action" | "recipe">): string {
  if (rule.action === "agent") return "Geolocation agent"
  const recipe = rule.recipe ?? ""
  return RECIPE_TITLE[recipe] ?? recipe
}

/** "Domain pivot with the site in its web address" */
export function startsText(rule: RuleOut): string {
  const taken = Object.values(rule.take).map((s) => inSentence(sourceText(s)))
  return `start ${actionTitle(rule)}${taken.length ? ` with ${taken.join(" and ")}` : ""}`
}

/** What a rule may use, and what it has used of its day. */
export function limitsText(rule: RuleOut): string {
  return `Today ${rule.today_starts} of ${rule.day_starts} starts and ${dollars.format(rule.today_usd)} of ${dollars.format(rule.day_usd)}, at most ${dollars.format(rule.run_usd)} each`
}

/** Whether its next start would cross a limit of today (UTC). */
export function usedUp(rule: RuleOut): boolean {
  // Sums of cents: a hair over isn't over.
  const next = rule.today_usd + rule.run_usd
  return rule.today_starts >= rule.day_starts || next - rule.day_usd > 1e-6
}

/** Why a rule left an alert alone, as a sentence. */
export function reasonText(start: RuleStartOut): string {
  const reason = start.reason ?? "no reason was given"
  // The server names what was missing as a rule does.
  const missing = /^the alert has no (\S+)$/.exec(reason)?.[1]
  return `Nothing started: ${missing ? `the alert doesn't have ${inSentence(sourceText(missing))}` : reason}`
}

const ENDED = new Set(["succeeded", "partial", "failed", "cancelled"])

/** Whether what became of an alert can still change: its rules look at it within a minute or two. */
export function unsettled(
  alert: AlertOut,
  starts: RuleStartOut[] | undefined,
  now: number
): boolean {
  if (!starts?.length) return now - Date.parse(alert.ts) < 5 * 60_000
  return starts.some((s) =>
    s.investigation_id
      ? s.investigation_status !== "closed"
      : s.job_id !== null && !ENDED.has(s.job_status ?? "")
  )
}

/** Recipes the browser tags a plain job with, and the checks of a monitor: no rule starts these. */
const NO_RULE = new Set([
  "reverse_video_search",
  "reverse_image_search",
  "monitor",
])
export const mayBeByRule = (recipe: string | null) =>
  recipe !== null && !NO_RULE.has(recipe)

/** After a rule is made, changed or deleted. */
export async function invalidateRules(queryClient: QueryClient) {
  const ids = [listRulesQueryKey(), listRuleStartsQueryKey()].map(
    ([key]) => key._id
  )
  await queryClient.invalidateQueries({
    predicate: ({ queryKey }) =>
      ids.includes(
        (queryKey[0] as { _id?: string } | undefined)?._id as (typeof ids)[0]
      ),
  })
}
