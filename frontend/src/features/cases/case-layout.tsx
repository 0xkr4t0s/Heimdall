import { Link, Outlet } from "@tanstack/react-router"

import { Button } from "@/components/ui/button"

// UI-001: case workspace header plus tabs. Each tab is its own route.
const TABS = [
  { to: "/cases/$caseId", label: "Overview", exact: true },
  { to: "/cases/$caseId/graph", label: "Graph", exact: false },
  { to: "/cases/$caseId/map", label: "Map", exact: false },
  { to: "/cases/$caseId/evidence", label: "Evidence", exact: false },
  { to: "/cases/$caseId/jobs", label: "Jobs", exact: false },
  { to: "/cases/$caseId/notes", label: "Notes", exact: false },
] as const

export function CaseLayout({ caseId }: { caseId: string }) {
  return (
    <div className="flex min-h-full flex-col">
      <header className="flex flex-col gap-3.5 border-b bg-card px-6 pt-5 md:px-10">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-col gap-0.5">
            <Link
              to="/cases"
              className="w-fit text-[13px] text-muted-foreground hover:text-foreground"
            >
              Cases
            </Link>
            {/* The case title comes from the cases API (M0.8). */}
            <h1 className="text-[1.375rem] font-semibold tracking-tight">
              Case {caseId}
            </h1>
          </div>
          <Button variant="outline" disabled>
            New job
          </Button>
        </div>
        <nav aria-label="Case sections" className="-mb-px flex flex-wrap gap-1">
          {TABS.map((tab) => (
            <Link
              key={tab.to}
              to={tab.to}
              params={{ caseId }}
              activeOptions={{ exact: tab.exact }}
              className="border-b-2 border-transparent px-3 py-2.5 text-muted-foreground hover:text-foreground"
              activeProps={{
                className: "border-primary! font-semibold text-foreground!",
                "aria-current": "page",
              }}
            >
              {tab.label}
            </Link>
          ))}
        </nav>
      </header>
      <div className="w-full max-w-[1400px] flex-1 px-6 py-7 md:px-10">
        <Outlet />
      </div>
    </div>
  )
}
