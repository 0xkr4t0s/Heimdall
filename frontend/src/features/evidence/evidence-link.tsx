import type * as React from "react"
import { Link } from "@tanstack/react-router"

import { useOpenEvidence } from "./open-evidence"

/** Marks the panel, for what has to know whether it is inside it. */
export const PANEL = "[data-slot=evidence-panel]"

/**
 * Every link to an evidence item (UI-010). A click opens the item in the panel over the page; its
 * address is the item on the case's Evidence tab, which a click with Ctrl, ⌘ or Shift opens.
 */
export function EvidenceLink({
  caseId,
  sha256,
  onClick,
  ...props
}: Omit<React.ComponentProps<"a">, "href" | "target"> & {
  caseId: string
  sha256: string
}) {
  const open = useOpenEvidence()
  return (
    <Link
      to="/cases/$caseId/evidence"
      params={{ caseId }}
      search={{ sha: sha256 }}
      // A click doesn't go there.
      preload={false}
      aria-haspopup="dialog"
      {...props}
      onClick={(e) => {
        onClick?.(e)
        if (e.defaultPrevented || e.button !== 0) return
        if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return
        e.preventDefault()
        open(
          { caseId, sha256 },
          { fromPanel: e.currentTarget.closest(PANEL) !== null }
        )
      }}
    />
  )
}
