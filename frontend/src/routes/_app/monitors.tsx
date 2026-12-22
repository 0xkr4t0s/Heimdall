import { createFileRoute } from "@tanstack/react-router"

import { MonitorsPage } from "@/features/monitors/monitors-page"

type MonitorsSearch = { rule?: string }

// CORE-016: `rule` is the one to bring into view, for links from what it started.
export const Route = createFileRoute("/_app/monitors")({
  staticData: { title: "Monitors" },
  validateSearch: (search: Record<string, unknown>): MonitorsSearch =>
    typeof search.rule === "string" && search.rule ? { rule: search.rule } : {},
  component: function Monitors() {
    return <MonitorsPage rule={Route.useSearch().rule} />
  },
})
