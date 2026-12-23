import * as React from "react"
import { useLocation, useRouter } from "@tanstack/react-router"

/** The evidence item open in the panel. It names its case, because the same file can be in several. */
export type OpenEvidence = {
  caseId: string
  sha256: string
  /** How many entries of the browser's history closing takes back: one, and one per item opened from within the panel. */
  depth: number
  /** The scroll position kept for the page underneath, which all of these entries share. */
  scrollKey: string
}

declare module "@tanstack/react-router" {
  interface HistoryState {
    evidence?: OpenEvidence
  }
}

type Location = { href: string; state: object }

/**
 * The open item is kept in the state of the browser's history, not in the address: Back closes the
 * panel and a reload keeps it, without every page's address having to know about it. A page that
 * goes somewhere else leaves it behind, which closes the panel.
 */
export function evidenceOf(location: Location): OpenEvidence | null {
  return (location.state as { evidence?: OpenEvidence }).evidence ?? null
}

/** The router's own key, except that opening and closing the panel leaves the page's scroll alone. */
export function scrollKeyOf(location: Location): string {
  return (
    evidenceOf(location)?.scrollKey ??
    (location.state as { __TSR_key?: string }).__TSR_key ??
    location.href
  )
}

export function useOpenedEvidence(): OpenEvidence | null {
  return useLocation({ select: evidenceOf })
}

/**
 * Opens an item in the panel. From the page, it takes the place of the one that is open, so that
 * one step back still closes the panel; from within the panel, Back returns to the item before.
 */
export function useOpenEvidence() {
  const router = useRouter()
  return (
    item: { caseId: string; sha256: string },
    { fromPanel = false }: { fromPanel?: boolean } = {}
  ) => {
    const here = router.state.location
    const open = evidenceOf(here)
    if (open?.caseId === item.caseId && open.sha256 === item.sha256) return
    const evidence: OpenEvidence = {
      caseId: item.caseId,
      sha256: item.sha256,
      depth: open ? open.depth + (fromPanel ? 1 : 0) : 1,
      scrollKey: scrollKeyOf(here),
    }
    void router.navigate({
      to: ".",
      search: true,
      hash: true,
      replace: open !== null && !fromPanel,
      resetScroll: false,
      hashScrollIntoView: false,
      state: (prev) => ({ ...prev, evidence }),
    })
  }
}

/** Closes the panel by going back to where it was opened, however many items were looked at. */
export function useCloseEvidence() {
  const router = useRouter()
  // Going back takes a moment. A second press meanwhile must not leave the page too.
  const closing = React.useRef(false)
  return () => {
    const open = evidenceOf(router.state.location)
    if (!open || closing.current) return
    closing.current = true
    router.history.go(-open.depth)
  }
}
