import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link, Outlet, useChildMatches } from "@tanstack/react-router"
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
import { cn } from "@/lib/utils"
import { CaseTabs } from "./case-tabs"

// Screens of tables, maps and the graph take the whole width; these are read, so they keep a measure.
const READ = new Set<string>([
  "/_app/cases/$caseId/",
  "/_app/cases/$caseId/reverse-search",
])

// UI-001: the case's title, tabs and actions on one line, over the open tab.
export function CaseLayout({ caseId }: { caseId: string }) {
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const [newJob, setNewJob] = React.useState(false)
  const read = useChildMatches({
    select: (matches) => matches.some((m) => READ.has(m.routeId)),
  })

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
      {/* Under 768 px the tabs get a line of their own. */}
      <header className="flex items-center gap-x-4 border-b bg-card px-6 max-md:flex-wrap md:h-12 md:px-10">
        <div className="flex min-w-0 items-center gap-2 max-md:h-12 max-md:flex-1 md:max-w-[26%] md:shrink-0">
          <Link
            to="/cases"
            className="shrink-0 text-sm text-muted-foreground hover:text-foreground"
          >
            Cases
          </Link>
          <span aria-hidden="true" className="text-sm text-muted-foreground">
            /
          </span>
          {kase.data ? (
            <>
              <h1
                className="truncate text-base font-semibold"
                title={kase.data.title}
              >
                {kase.data.title}
              </h1>
              {archived ? <StatusBadge status="off" label="Archived" /> : null}
            </>
          ) : (
            <Skeleton className="h-5 w-40" />
          )}
        </div>
        <CaseTabs
          caseId={caseId}
          className="-mb-px flex-1 max-md:order-last max-md:basis-full"
        />
        <div className="flex shrink-0 gap-2">
          <Button
            variant="outline"
            size="sm"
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
              className={buttonVariants({ size: "sm" })}
            >
              <SearchIcon />
              Reverse search
            </Link>
          ) : null}
        </div>
      </header>
      <NewJobDialog caseId={caseId} open={newJob} onOpenChange={setNewJob} />
      <div
        className={cn(
          "w-full flex-1 px-6 py-7 md:px-10",
          read && "max-w-[1400px]"
        )}
      >
        <Outlet />
      </div>
    </div>
  )
}
