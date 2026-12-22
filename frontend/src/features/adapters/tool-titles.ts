import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import { listAdaptersOptions } from "@/api/gen/@tanstack/react-query.gen"

// UI-009, docs/12 §9: screens name a tool by its title. Its id stays on Adapter health and in
// console density.

const NOT_TOOLS: Record<string, string> = {
  operator: "You",
  ai: "AI",
  // Heimdall's own, so not in the list of tools (CORE-011, AI-003).
  case_export: "Case report",
  report_narrative: "Report narrative",
}

/** Tool titles by id; empty until the list has loaded. */
export function useToolTitles(): Record<string, string> {
  const { data } = useQuery(listAdaptersOptions())
  return React.useMemo(
    () => Object.fromEntries((data ?? []).map((a) => [a.name, a.title])),
    [data]
  )
}

/** Names what a fact or file came from: a tool by its title, or who else it was. A tool that is no
 * longer installed keeps its id. */
export function useSourceTitle(): (source: string) => string {
  const titles = useToolTitles()
  return React.useCallback(
    (source) => titles[source] ?? NOT_TOOLS[source] ?? source,
    [titles]
  )
}
