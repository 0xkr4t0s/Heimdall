import type { JobIn, PivotOut } from "@/api/gen/types.gen"
import { schemaLabel } from "@/features/graph/model"
import { keyOf } from "./model"

// GRAPH-011, GRAPH-007: one tool on every entity of a set. A job belongs to one case and has at
// most 100 runs, and one request lists at most 50 inputs, so a set can need several.

export const RUNS_PER_JOB = 50
/** Each entity is asked what can run on it, so a set has to have an end. */
export const MAX_RUN_ENTITIES = 1000

export type RunCase = {
  id: string
  title: string
  noisyActions: boolean
  archived: boolean
}
export type EntityPivots = { caseId: string; pivots: PivotOut[] }

export type PlannedJob = { caseId: string; runs: number; body: JobIn }
export type LeftOut = { caseId: string; runs: number; why: string }

/** A tool on one kind of value, e.g. website scans on web addresses. */
export type ToolPlan = {
  key: string
  title: string
  /** What it runs on, in words. */
  on: string
  /** Entities that have such a value, in the cases it can run in. */
  entities: number
  runs: number
  jobs: PlannedJob[]
  leftOut: LeftOut[]
  noisy: boolean
}

const KINDS: Record<string, [string, string]> = {
  Url: ["web address", "web addresses"],
  EmailAddress: ["email address", "email addresses"],
  Phone: ["phone number", "phone numbers"],
  Image: ["image", "images"],
  Video: ["video", "videos"],
  Audio: ["recording", "recordings"],
  Text: ["text file", "text files"],
  Evidence: ["file", "files"],
  CompanyId: ["company number", "company numbers"],
}

/** "43 web addresses"; for a type, the entities' names are what runs. */
export function onText(kind: string, n: number): string {
  const many = n.toLocaleString("en")
  const words = KINDS[kind]
  if (words) return `${many} ${words[n === 1 ? 0 : 1]}`
  return `${many} ${n === 1 ? "name" : "names"} (${schemaLabel(kind)})`
}

/** What each tool would do on a set, the one with the most runs first. */
export function planTools(found: EntityPivots[], cases: RunCase[]): ToolPlan[] {
  type Tool = {
    first: PivotOut
    byCase: Map<string, { inputs: Map<string, PivotOut>; entities: number }>
  }
  const tools = new Map<string, Tool>()
  for (const { caseId, pivots } of found) {
    const counted = new Set<string>()
    for (const pivot of pivots) {
      const key = `${pivot.adapter}:${pivot.kind}`
      const tool = tools.get(key) ?? { first: pivot, byCase: new Map() }
      tools.set(key, tool)
      const here = tool.byCase.get(caseId) ?? { inputs: new Map(), entities: 0 }
      tool.byCase.set(caseId, here)
      // Two entities with the same value need one run.
      here.inputs.set(keyOf(pivot.input), pivot)
      if (!counted.has(key)) here.entities += 1
      counted.add(key)
    }
  }
  const plans = [...tools].map(([key, tool]): ToolPlan => {
    const jobs: PlannedJob[] = []
    const leftOut: LeftOut[] = []
    let entities = 0
    let noisy = false
    for (const [caseId, { inputs, entities: here }] of tool.byCase) {
      const kase = cases.find((c) => c.id === caseId)
      const all = [...inputs.values()]
      const off = !tool.first.enabled
        ? (tool.first.off_reason ?? "turned off")
        : !kase
          ? "the case could not be read"
          : kase.archived
            ? "the case is archived"
            : null
      const quiet =
        kase && !kase.noisyActions ? all.filter((p) => !p.noisy) : all
      const allowed = off ? [] : quiet
      const held = all.length - allowed.length
      if (held)
        leftOut.push({
          caseId,
          runs: held,
          why: off ?? "needs noisy actions on for this case",
        })
      if (!allowed.length) continue
      entities += here
      noisy ||= allowed.some((p) => p.noisy)
      for (let n = 0; n < allowed.length; n += RUNS_PER_JOB) {
        const part = allowed.slice(n, n + RUNS_PER_JOB).map((p) => p.input)
        jobs.push({
          caseId,
          runs: part.length,
          body:
            part.length === 1
              ? { adapters: [tool.first.adapter], input: part[0] }
              : { adapters: [tool.first.adapter], input: {}, each: part },
        })
      }
    }
    const runs = jobs.reduce((sum, j) => sum + j.runs, 0)
    return {
      key,
      title: tool.first.title,
      on: onText(
        tool.first.kind,
        runs || leftOut.reduce((sum, l) => sum + l.runs, 0)
      ),
      entities,
      runs,
      jobs,
      leftOut,
      noisy,
    }
  })
  return plans.sort((a, b) => b.runs - a.runs || a.title.localeCompare(b.title))
}
