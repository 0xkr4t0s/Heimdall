import { Link } from "@tanstack/react-router"

import { buttonVariants } from "@/components/ui/button"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { describe, isCaseInvestigation } from "@/features/inbox/model"
import type { Inbox, WaitingItem } from "@/features/inbox/use-inbox"
import { Thumbnail } from "./overview-side"
import { OverviewSection, quietLink } from "./overview-parts"

const SHOWN = 5

/** What waits in this case. Two things that may be one are left to the merge suggestions below it. */
export function waitingIn(inbox: Inbox, caseId: string): WaitingItem[] {
  return inbox.waiting.filter(
    (w) => w.case?.id === caseId && w.kind !== "merge"
  )
}

// UI-013, UI-007: what waits for the operator in this case, each with the way to its action.
export function CaseWaiting({
  items,
  since,
  unlisted,
}: {
  items: WaitingItem[]
  /** The last visit, to say what is new. */
  since: string | null
  /** The list across cases was cut short, so more may wait here. */
  unlisted: boolean
}) {
  const sourceTitle = useSourceTitle()
  if (!items.length && !unlisted) return null
  const more = items.length - SHOWN
  return (
    <OverviewSection title="Waiting for you">
      {items.length ? (
        <ul className="divide-y divide-warning-border rounded-xl border border-warning-border bg-warning-muted">
          {items.slice(0, SHOWN).map((item) => {
            const { title, detail } = describe(item, sourceTitle)
            return (
              <li
                key={item.id}
                className="flex flex-wrap items-center gap-x-4 gap-y-2.5 px-4 py-3"
              >
                {item.kind === "investigation" &&
                item.subject &&
                !isCaseInvestigation(item) ? (
                  <Thumbnail
                    caseId={item.case.id}
                    sha256={item.subject.sha256}
                    className="h-14 w-22 shrink-0 rounded-md"
                  />
                ) : null}
                <div className="flex min-w-0 flex-1 basis-64 flex-col gap-0.5">
                  <p className="font-semibold break-words">
                    {title}
                    {since && Date.parse(item.since) > Date.parse(since) ? (
                      <span className="ml-2 text-xs font-semibold text-warning">
                        New
                      </span>
                    ) : null}
                  </p>
                  {detail ? (
                    <p className="line-clamp-2 text-sm break-words text-text-secondary">
                      {detail}
                    </p>
                  ) : null}
                </div>
                <Act item={item} />
              </li>
            )
          })}
        </ul>
      ) : null}
      {more > 0 || unlisted ? (
        <p className="text-sm text-muted-foreground">
          {more > 0
            ? `${more.toLocaleString("en")} more ${more === 1 ? "waits" : "wait"} in this case. `
            : "More may wait in this case. "}
          <Link to="/" className={quietLink}>
            Open Waiting for you
          </Link>
        </p>
      ) : null}
    </OverviewSection>
  )
}

/** Goes where the item is dealt with; what needs its details first opens in Waiting for you. */
function Act({ item }: { item: WaitingItem }) {
  const look = buttonVariants({ size: "sm" })
  switch (item.kind) {
    case "proposals":
      return (
        <Link
          to="/cases/$caseId/proposals"
          params={{ caseId: item.case.id }}
          className={look}
        >
          Review
        </Link>
      )
    case "recipe":
      return (
        <Link
          to="/cases/$caseId/jobs/$jobId"
          params={{ caseId: item.case.id, jobId: item.job_id }}
          className={look}
        >
          Choose them
        </Link>
      )
    case "investigation":
      if (
        isCaseInvestigation(item) &&
        (item.reason === "done" || item.reason === "plan")
      )
        return (
          <Link
            to="/cases/$caseId/investigations/$investigationId"
            params={{
              caseId: item.case.id,
              investigationId: item.investigation_id,
            }}
            className={look}
          >
            {item.reason === "plan" ? "Read the plan" : "Check it"}
          </Link>
        )
      if (item.reason === "done" && item.open_candidates > 0)
        return (
          <Link
            to="/cases/$caseId/geolocate/$investigationId/check"
            params={{
              caseId: item.case.id,
              investigationId: item.investigation_id,
            }}
            className={look}
          >
            Check it
          </Link>
        )
  }
  return (
    <Link to="/" search={{ item: item.id }} className={look}>
      {item.kind === "alerts" ? "Look at it" : "Answer it"}
    </Link>
  )
}
