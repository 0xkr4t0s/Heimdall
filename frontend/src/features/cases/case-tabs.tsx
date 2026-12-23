import * as React from "react"
import { Link, useMatchRoute } from "@tanstack/react-router"
import { ChevronDownIcon } from "lucide-react"
import { flushSync } from "react-dom"

import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { cn } from "@/lib/utils"
import { fitTabs, type TabSizes } from "./fit-tabs"

// UI-001: each tab is its own route.
const TABS = [
  { to: "/cases/$caseId", label: "Overview", exact: true },
  { to: "/cases/$caseId/graph", label: "Graph", exact: false },
  { to: "/cases/$caseId/explore", label: "Explorer", exact: false },
  { to: "/cases/$caseId/ask", label: "Ask", exact: false },
  { to: "/cases/$caseId/proposals", label: "Proposals", exact: false },
  { to: "/cases/$caseId/map", label: "Map", exact: false },
  { to: "/cases/$caseId/timeline", label: "Timeline", exact: false },
  { to: "/cases/$caseId/incidents", label: "Incidents", exact: false },
  { to: "/cases/$caseId/evidence", label: "Evidence", exact: false },
  { to: "/cases/$caseId/jobs", label: "Jobs", exact: false },
  { to: "/cases/$caseId/notes", label: "Notes", exact: false },
  { to: "/cases/$caseId/dossiers", label: "Dossiers", exact: false },
  { to: "/cases/$caseId/report", label: "Report", exact: false },
] as const

const tabClass =
  "flex h-12 shrink-0 items-center border-b-2 border-transparent px-2.5 text-sm whitespace-nowrap text-muted-foreground hover:text-foreground"
const openClass = "border-primary! font-semibold text-foreground!"
// Out of sight, out of the tab order and out of the flow, but still there to be measured.
const awayClass = "invisible absolute top-0 left-0"

/** The case's tabs on one line: those that fit, in order, and the rest under More. */
export function CaseTabs({
  caseId,
  className,
}: {
  caseId: string
  className?: string
}) {
  const matchRoute = useMatchRoute()
  const open = TABS.findIndex((tab) =>
    matchRoute({ to: tab.to, params: { caseId }, fuzzy: !tab.exact })
  )
  const nav = React.useRef<HTMLElement>(null)
  const more = React.useRef<HTMLButtonElement>(null)
  const openName = React.useRef<HTMLSpanElement>(null)
  const [sizes, setSizes] = React.useState<TabSizes>()

  React.useLayoutEffect(() => {
    const line = nav.current
    if (!line) return
    const tabs = [...line.querySelectorAll<HTMLElement>("[data-case-tab]")]
    const width = (el: HTMLElement | null) =>
      el?.getBoundingClientRect().width ?? 0
    // Called before the first paint, on a resize, when the font arrives and when another tab opens
    // (the open one is bold). flushSync puts the result in the same frame.
    const observer = new ResizeObserver(() => {
      const next = {
        line: width(line),
        tabs: tabs.map(width),
        more: width(more.current) - width(openName.current),
      }
      flushSync(() => setSizes(next))
    })
    for (const el of [line, ...tabs]) observer.observe(el)
    return () => observer.disconnect()
  }, [])

  const count = sizes ? fitTabs(sizes, open) : TABS.length
  const openInMore = open >= count ? TABS[open] : undefined

  return (
    <nav
      ref={nav}
      aria-label="Case sections"
      className={cn("relative flex min-w-0", className)}
    >
      {TABS.map((tab, i) => (
        <Link
          key={tab.to}
          to={tab.to}
          params={{ caseId }}
          data-case-tab
          activeOptions={{ exact: tab.exact }}
          className={cn(tabClass, i >= count && awayClass)}
          activeProps={{ className: openClass, "aria-current": "page" }}
        >
          {tab.label}
        </Link>
      ))}
      <DropdownMenu>
        <DropdownMenuTrigger
          ref={more}
          className={cn(
            tabClass,
            "gap-1",
            openInMore && openClass,
            count === TABS.length && awayClass
          )}
        >
          <span>
            More
            {openInMore ? (
              <span ref={openName}>: {openInMore.label}</span>
            ) : null}
          </span>
          <ChevronDownIcon aria-hidden="true" className="size-3.5" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-auto min-w-40">
          {TABS.slice(count).map((tab) => (
            <DropdownMenuItem
              key={tab.to}
              className="px-2 py-1.5"
              render={
                <Link
                  to={tab.to}
                  params={{ caseId }}
                  activeOptions={{ exact: tab.exact }}
                  activeProps={{
                    className: "font-semibold",
                    "aria-current": "page",
                  }}
                />
              }
            >
              {tab.label}
            </DropdownMenuItem>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
    </nav>
  )
}
