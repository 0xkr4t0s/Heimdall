import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link, Outlet } from "@tanstack/react-router"
import { SearchIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import { getCaseOptions } from "@/api/gen/@tanstack/react-query.gen"
import { StatusBadge } from "@/components/status-badge"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { NewJobDialog } from "@/features/jobs/new-job-dialog"

// UI-001: case workspace header plus tabs. Each tab is its own route.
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

export function CaseLayout({ caseId }: { caseId: string }) {
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const [newJob, setNewJob] = React.useState(false)

  if (kase.isError) {
    return (
      <div className="px-6 py-10 md:px-10">
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyTitle>Case not available</EmptyTitle>
            <EmptyDescription>{errorMessage(kase.error)}</EmptyDescription>
          </EmptyHeader>
          <Link to="/cases" className="text-accent-foreground hover:underline">
            Back to cases
          </Link>
        </Empty>
      </div>
    )
  }
  const archived = kase.data?.status === "archived"

  return (
    <div className="flex min-h-full flex-col">
      <header className="flex flex-col gap-3.5 border-b bg-card px-6 pt-5 md:px-10">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-col gap-0.5">
            <Link
              to="/cases"
              className="w-fit text-sm text-muted-foreground hover:text-foreground"
            >
              Cases
            </Link>
            {kase.data ? (
              <h1 className="flex items-center gap-3 text-xl font-semibold tracking-tight">
                {kase.data.title}
                {archived ? (
                  <StatusBadge status="off" label="Archived" />
                ) : null}
              </h1>
            ) : (
              <Skeleton className="h-7 w-72" />
            )}
          </div>
          <div className="flex flex-wrap gap-2">
            <Button
              variant="outline"
              disabled={!kase.data || archived}
              title={archived ? "Reopen the case to run jobs" : undefined}
              onClick={() => setNewJob(true)}
            >
              New job
            </Button>
            {kase.data && !archived ? (
              <Link
                to="/cases/$caseId/reverse-search"
                params={{ caseId }}
                className={buttonVariants()}
              >
                <SearchIcon />
                Reverse search
              </Link>
            ) : null}
          </div>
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
      <NewJobDialog caseId={caseId} open={newJob} onOpenChange={setNewJob} />
      <div className="w-full max-w-[1400px] flex-1 px-6 py-7 md:px-10">
        <Outlet />
      </div>
    </div>
  )
}
