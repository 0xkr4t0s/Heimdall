import * as React from "react"
import { keepPreviousData, useQuery } from "@tanstack/react-query"

import { getInboxOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { InboxInvestigation, InboxOut } from "@/api/gen/types.gen"
import { inUse, useVisit } from "./visit"

const ASK_EVERY_MS = 20_000

export type WaitingItem = InboxOut["waiting"][number]

export type Inbox = {
  /** What needs the operator, as the server orders it. */
  waiting: WaitingItem[]
  /** All of it: the list holds at most 200 of a kind. */
  total: number
  /** Investigations the operator paused. They ask for nothing (12 §6). */
  paused: InboxInvestigation[]
}

export function splitInbox(out: InboxOut): Inbox {
  const isPaused = (w: WaitingItem): w is InboxInvestigation =>
    w.kind === "investigation" && w.reason === "paused"
  const paused = out.waiting.filter(isPaused)
  return {
    waiting: out.waiting.filter((w) => !isPaused(w)),
    total: out.waiting_total - paused.length,
    paused,
  }
}

/**
 * What waits, runs and ended (UI-007), for the rail, the page title and the screen: one read, asked
 * again while the app is in use, also in a tab in the background, so that its title stays right.
 */
export function useInbox() {
  const { since } = useVisit()
  const query = useQuery({
    ...getInboxOptions(since ? { query: { since } } : undefined),
    placeholderData: keepPreviousData,
    refetchInterval: () => (inUse() ? ASK_EVERY_MS : false),
    refetchIntervalInBackground: true,
  })
  const inbox = React.useMemo(
    () => (query.data ? splitInbox(query.data) : undefined),
    [query.data]
  )
  return { query, inbox }
}
