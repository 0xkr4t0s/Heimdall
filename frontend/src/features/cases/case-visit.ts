import * as React from "react"

import { VISIT_GAP_MS } from "@/features/inbox/visit"
import { readPreference, writePreference } from "@/lib/preferences"

// UI-013: "since you were last here", for each case. As with the visits of Waiting for you, coming
// back within half an hour goes on with the same look at the case, so a reload or a glance at
// another tab doesn't empty the list. Kept per browser: two times a case, and nothing about it.

const VISITS = "case-visits"
const MAX_CASES = 300

type CaseVisit = {
  /** When the overview was left before this visit; null on the first one. */
  since: string | null
  /** When it was last looked at. */
  seen: string
}

function readVisits(): Record<string, CaseVisit> {
  try {
    const all: unknown = JSON.parse(readPreference(VISITS) ?? "")
    return all && typeof all === "object" && !Array.isArray(all)
      ? (all as Record<string, CaseVisit>)
      : {}
  } catch {
    return {}
  }
}

function write(caseId: string, visit: CaseVisit): void {
  const others = Object.entries(readVisits()).filter(([id]) => id !== caseId)
  // The one looked at last goes last, so that the oldest fall out.
  writePreference(
    VISITS,
    JSON.stringify(
      Object.fromEntries([...others.slice(1 - MAX_CASES), [caseId, visit]])
    )
  )
}

/** The operator looks at the case. Answers since when things are new to them. */
export function openCase(caseId: string, now = Date.now()): string | null {
  const last = readVisits()[caseId]
  const seen = Date.parse(last?.seen ?? "")
  // A clock that was set back also starts a new visit.
  const same = Math.abs(now - seen) <= VISIT_GAP_MS
  const before = seen < now ? new Date(seen).toISOString() : null
  const since = same ? (last?.since ?? null) : before
  write(caseId, { since, seen: new Date(now).toISOString() })
  return since
}

/** The operator stops looking, however long they did: the visit ends from here on. */
export function leaveCase(caseId: string, now = Date.now()): void {
  const since = readVisits()[caseId]?.since ?? null
  write(caseId, { since, seen: new Date(now).toISOString() })
}

/**
 * When the case's overview was last left, or null when this browser never showed it. `undefined`
 * until it is known. While the page stays in view its list keeps growing: only going away and
 * coming back starts a new visit.
 */
export function useCaseVisit(caseId: string): string | null | undefined {
  const [visit, setVisit] = React.useState<{
    caseId: string
    since: string | null
  }>()
  React.useEffect(() => {
    let looking = false
    const look = () => {
      if (document.hidden) return
      looking = true
      setVisit({ caseId, since: openCase(caseId) })
    }
    const leave = () => {
      if (looking) leaveCase(caseId)
      looking = false
    }
    const change = () => (document.hidden ? leave() : look())
    look()
    document.addEventListener("visibilitychange", change)
    window.addEventListener("pagehide", leave)
    window.addEventListener("pageshow", change)
    return () => {
      document.removeEventListener("visibilitychange", change)
      window.removeEventListener("pagehide", leave)
      window.removeEventListener("pageshow", change)
      leave()
    }
  }, [caseId])
  return visit?.caseId === caseId ? visit.since : undefined
}
