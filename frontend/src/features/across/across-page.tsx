import * as React from "react"
import {
  keepPreviousData,
  useInfiniteQuery,
  useQuery,
} from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { HistoryIcon, TableIcon } from "lucide-react"

import { entityAcrossOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { Across, ExploreSet } from "@/api/gen/types.gen"
import { PageHeader } from "@/components/page-header"
import { Button, buttonVariants } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { errorText, exploreOptions } from "@/features/explore/queries"
import { schemaLabel } from "@/features/graph/model"
import { useJobsRefresh } from "@/features/graph/use-jobs-refresh"
import { cn } from "@/lib/utils"
import { ChangesSince } from "./changes"
import { Files } from "./files"
import { Links } from "./links"
import {
  around,
  atText,
  captionOf,
  caseCount,
  casesOf,
  filesOf,
  today,
} from "./model"
import { Notes } from "./notes"
import { Places } from "./places"
import { SameThing } from "./same-as"
import { Tools } from "./tools"
import { Values } from "./values"

// GRAPH-013: one person, company or other thing in every case that knows it, now or as Heimdall
// knew it on a past date. Computed on read: cases share no rows and nothing is merged.
export function AcrossPage({
  entityId,
  at,
  onAtChange,
}: {
  entityId: string
  at: string | undefined
  onAtChange: (at: string | undefined) => void
}) {
  const across = useQuery({
    ...entityAcrossOptions({
      path: { entity_id: entityId },
      query: at ? { at } : {},
    }),
    // The page stays, greyed, while another date loads.
    placeholderData: keepPreviousData,
  })
  // Jobs started here: when one ends, the page reloads to show what it found.
  const [jobs, setJobs] = React.useState<string[]>([])
  const followJob = React.useCallback(
    (id: string) => setJobs((all) => [...all, id]),
    []
  )
  useJobsRefresh(jobs)
  const page = across.data
  const n = page ? caseCount(page) : 0
  // On a date before anything was known, its name is what it is called now.
  const entity =
    page?.entity ?? page?.changes?.joined.find((m) => m.id === entityId)?.entity

  return (
    <>
      <PageHeader
        title={
          entity
            ? captionOf(entity)
            : across.isPending
              ? "Loading…"
              : "One thing across cases"
        }
        description={
          page?.entity
            ? `${schemaLabel(page.entity.schema)} in ${n === 1 ? "one case" : `${n} cases`}`
            : undefined
        }
        actions={
          <>
            <LookBack at={at} onChange={onAtChange} />
            {page?.known && !at ? (
              <Link
                to="/explore"
                search={{
                  where: [
                    {
                      linked: {
                        to: { ids: page.entities.map((e) => e.id) },
                      },
                    },
                  ],
                }}
                className={cn(buttonVariants({ variant: "outline" }))}
              >
                <TableIcon />
                Links in the Explorer
              </Link>
            ) : null}
          </>
        }
      />
      <div className="flex w-full max-w-[1400px] flex-col gap-5 px-6 py-7 md:px-10">
        {at ? (
          <div
            role="status"
            className="flex flex-wrap items-center gap-3 rounded-xl border border-accent-foreground/30 bg-accent px-4 py-3"
          >
            <HistoryIcon aria-hidden="true" className="size-4 shrink-0" />
            <p className="min-w-0 flex-1">
              As Heimdall knew it on {atText(at)}. That is what the cases held
              by then, not what was true then. To run tools or add anything, go
              back to now.
            </p>
            <Button
              variant="outline"
              size="sm"
              onClick={() => onAtChange(undefined)}
            >
              Back to now
            </Button>
          </div>
        ) : null}
        {across.isError ? (
          <p className="text-destructive">{errorText(across.error)}</p>
        ) : !page ? (
          <Skeleton className="h-64" />
        ) : (
          <div
            aria-busy={across.isPlaceholderData}
            className={cn(
              "flex flex-col gap-5",
              across.isPlaceholderData && "pointer-events-none opacity-60"
            )}
          >
            <Body page={page} at={at} onJobStarted={followJob} />
          </div>
        )}
      </div>
    </>
  )
}

function Body({
  page,
  at,
  onJobStarted,
}: {
  page: Across
  at: string | undefined
  onJobStarted: (jobId: string) => void
}) {
  const ids = React.useMemo(() => around(page), [page])
  if (!page.known)
    return (
      <>
        <p className="rounded-xl border bg-card p-6 text-center text-muted-foreground">
          {at
            ? "Nothing was known about it by then."
            : "Nothing is stated about it any more. Look back to an earlier date to see what was."}
        </p>
        {page.changes && at ? (
          <ChangesSince page={page} changes={page.changes} at={at} />
        ) : null}
      </>
    )
  return (
    <>
      {page.truncated ? (
        <p className="text-text-secondary">
          There is more than fits on this page. The Explorer and each
          case&apos;s graph have the rest.
        </p>
      ) : null}
      <div className="grid items-start gap-5 lg:grid-cols-[minmax(0,5fr)_minmax(0,3fr)]">
        <div className="flex min-w-0 flex-col gap-5">
          {page.changes && at ? (
            <ChangesSince page={page} changes={page.changes} at={at} />
          ) : null}
          <Values page={page} at={at} />
          <Links page={page} at={at} />
          <MediaOf page={page} ids={ids} />
          <Places ids={ids} at={at} />
        </div>
        <div className="flex min-w-0 flex-col gap-5">
          <SameThing page={page} at={at} />
          <Notes page={page} at={at} />
          {at ? null : <Tools page={page} onJobStarted={onJobStarted} />}
        </div>
      </div>
    </>
  )
}

function MediaOf({ page, ids }: { page: Across; ids: string[] }) {
  const holders: ExploreSet = {
    find: {
      where: [{ in: { ids } }, { value: { props: ["contentHash"] } }],
    },
  }
  const found = useInfiniteQuery(
    exploreOptions({ set: holders, columns: ["contentHash"], limit: 100 })
  )
  const files = React.useMemo(
    () => filesOf(page, found.data?.pages.flatMap((p) => p.items) ?? []),
    [page, found.data]
  )
  return (
    <Files
      files={files}
      loading={found.isPending}
      error={found.isError ? errorText(found.error) : null}
      cases={casesOf(page)}
    />
  )
}

function LookBack({
  at,
  onChange,
}: {
  at: string | undefined
  onChange: (at: string | undefined) => void
}) {
  const id = React.useId()
  const day = at?.slice(0, 10) ?? ""
  // A date typed digit by digit passes through others: it is asked for once it is whole.
  const [draft, setDraft] = React.useState(day)
  const [shown, setShown] = React.useState(day)
  if (shown !== day) {
    setShown(day)
    setDraft(day)
  }
  const ask = () => {
    if (draft === day) return
    if (!draft) onChange(undefined)
    else if (draft <= today()) onChange(draft)
  }
  return (
    <form
      className="flex items-center gap-2"
      onSubmit={(e) => {
        e.preventDefault()
        ask()
      }}
    >
      <label htmlFor={id} className="text-sm text-muted-foreground">
        Look back to
      </label>
      <Input
        id={id}
        type="date"
        max={today()}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        className="w-auto"
      />
      <Button type="submit" variant="outline" disabled={draft === day}>
        Show
      </Button>
    </form>
  )
}
