import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import { getTimelineOptions } from "@/api/gen/@tanstack/react-query.gen"
import { Segmented } from "@/components/segmented"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { AddToDossier } from "@/features/dossier/add-to-dossier"
import { cn } from "@/lib/utils"
import { Copies } from "./copies"
import { Axis, Legend, MediaRow, ROW } from "./media-row"
import { domainOf } from "./model"

// MV-018: every time claim about each media item of the case, with its evidence and trust, on one
// time axis. Everything the axis shows is also in words beside it. An open item also lists where it
// was posted, earliest first (INV-010).

export function TimelinePage({ caseId }: { caseId: string }) {
  const timeline = useQuery(getTimelineOptions({ path: { case_id: caseId } }))
  const [toggled, setToggled] = React.useState<Record<string, boolean>>({})
  const [range, setRange] = React.useState<"all" | "open">("all")

  if (timeline.isPending) return <Skeleton className="h-64 w-full" />
  if (timeline.isError)
    return <p className="text-destructive">{errorMessage(timeline.error)}</p>
  const { items } = timeline.data
  if (items.length === 0)
    return (
      <Notice title="No media yet">
        Upload an image or a video in the Evidence tab, or download one with a
        job. Every date that the case finds about it is collected here.
      </Notice>
    )

  const isOpen = (sha: string) => toggled[sha] ?? sha === items[0]?.sha256
  const open = items.filter((i) => isOpen(i.sha256))
  const domain = domainOf(range === "open" && open.length > 0 ? open : items)

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-x-6 gap-y-3">
        <p className="max-w-2xl text-muted-foreground">
          When each image and video was made, as far as its dates can tell.
          Earliest first. Open an item to see every date and where it comes
          from.
        </p>
        <div className="flex-1" />
        <Segmented
          label="Time range"
          value={range}
          options={[
            { value: "all", label: "All media" },
            { value: "open", label: "Open items" },
          ]}
          onChange={setRange}
        />
        <AddToDossier
          caseId={caseId}
          block={
            // As many as a block can name; without names it shows all there are.
            range === "open" && open.length > 0 && open.length <= 200
              ? { kind: "timeline", media: open.map((i) => i.sha256) }
              : { kind: "timeline" }
          }
        />
      </div>
      <div className="rounded-xl border bg-card">
        <div className={cn(ROW, "items-end border-b px-5 py-3")}>
          <Legend />
          {domain ? <Axis domain={domain} /> : null}
        </div>
        <ul aria-label="Media by time">
          {items.map((item) => (
            <MediaRow
              key={item.sha256}
              caseId={caseId}
              item={item}
              domain={domain}
              open={isOpen(item.sha256)}
              more={<Copies caseId={caseId} item={item} />}
              onToggle={() =>
                setToggled((t) => ({
                  ...t,
                  [item.sha256]: !isOpen(item.sha256),
                }))
              }
            />
          ))}
        </ul>
      </div>
    </div>
  )
}

function Notice({
  title,
  children,
}: {
  title: string
  children: React.ReactNode
}) {
  return (
    <Empty className="border bg-card">
      <EmptyHeader>
        <EmptyTitle>{title}</EmptyTitle>
        <EmptyDescription>{children}</EmptyDescription>
      </EmptyHeader>
    </Empty>
  )
}
