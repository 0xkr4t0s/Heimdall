import * as React from "react"
import { CopyIcon } from "lucide-react"

import type { EvidenceEntryOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { formatBytes, formatTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { EvidenceThumbnail } from "./evidence-thumbnail"
import { folded, groupName, KINDS, tileName, type Section } from "./groups"

/** The case's evidence as pictures, under a heading for each thing that came in (UI-010). */
export function EvidenceGallery({
  sections,
  selected,
  lookalikes,
  onSelect,
}: {
  sections: Section[]
  selected: string | undefined
  /** Items with a near-duplicate, here or in another case (MV-014). */
  lookalikes: ReadonlySet<string>
  onSelect: (sha256: string) => void
}) {
  return (
    <div className="flex flex-col gap-7">
      {sections.map((section) => (
        <GallerySection
          key={section.key}
          section={section}
          selected={selected}
          lookalikes={lookalikes}
          onSelect={onSelect}
        />
      ))}
    </div>
  )
}

function GallerySection({
  section,
  selected,
  lookalikes,
  onSelect,
}: {
  section: Section
  selected: string | undefined
  lookalikes: ReadonlySet<string>
  onSelect: (sha256: string) => void
}) {
  const heading = React.useId()
  const [open, setOpen] = React.useState(false)
  const shown = open ? section.items : folded(section.items, selected)
  return (
    <section aria-labelledby={heading} className="flex flex-col gap-2.5">
      <Heading id={heading} section={section} />
      <ul className="grid grid-cols-[repeat(auto-fill,minmax(9.5rem,1fr))] gap-x-3.5 gap-y-4">
        {shown.map((item) => (
          <li key={item.sha256} className="min-w-0">
            <Tile
              item={item}
              on={item.sha256 === selected}
              lookalike={lookalikes.has(item.sha256)}
              onSelect={() => onSelect(item.sha256)}
            />
          </li>
        ))}
      </ul>
      {open || shown.length < section.items.length ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
        >
          {open ? "Show fewer" : `Show all ${section.items.length} files`}
        </Button>
      ) : null}
    </section>
  )
}

function Heading({ id, section }: { id: string; section: Section }) {
  const sourceTitle = useSourceTitle()
  const [group] = section.groups
  const shared = section.groups.length > 1
  const by = group.adapter
    ? sourceTitle(group.adapter)
    : group.origin === "upload"
      ? "you"
      : null
  const how =
    group.origin === "upload"
      ? "Uploaded"
      : group.origin === "capture"
        ? "Captured"
        : group.origin === "download"
          ? "Downloaded"
          : group.origin === "derived"
            ? "Made"
            : "Saved"
  const from = by ? `${how} by ${by}` : how
  // Newest first, so the last of them is the oldest.
  const oldest = section.groups.at(-1)!.captured_at
  return (
    <div className="flex min-w-0 flex-wrap items-baseline gap-x-2.5 gap-y-0.5">
      <h2
        id={id}
        className="max-w-full truncate text-base font-semibold"
        title={shared ? undefined : (group.source_url ?? groupName(group))}
      >
        {shared ? from : groupName(group)}
      </h2>
      <p className="text-sm text-muted-foreground">
        {shared ? null : `${from}, `}
        <Time value={oldest} />
        {formatTime(oldest).text ===
        formatTime(group.captured_at).text ? null : (
          <>
            {" to "}
            <Time value={group.captured_at} />
          </>
        )}
        . {countsOf(section)}
        {group.source_deleted ? " What they were made from was deleted." : null}
      </p>
    </div>
  )
}

function countsOf({ groups, items }: Section): string {
  const made = items.filter((i) => i.derived_from_sha256).length
  const came = items.length - made
  const files = (n: number) => `${n} ${n === 1 ? "file" : "files"}`
  if (groups[0].source_deleted) return `${files(items.length)} left.`
  if (made === 0) return `${files(came)}.`
  return came === 1
    ? `${files(made)} made from it.`
    : `${files(came)}, ${made} more made from them.`
}

function Tile({
  item,
  on,
  lookalike,
  onSelect,
}: {
  item: EvidenceEntryOut
  on: boolean
  lookalike: boolean
  onSelect: () => void
}) {
  const kind = KINDS.find((k) => k.value === item.kind)
  return (
    <button
      type="button"
      aria-pressed={on}
      title={item.original_name ?? undefined}
      onClick={onSelect}
      className="flex w-full flex-col gap-1.5 rounded-lg text-left"
    >
      <EvidenceThumbnail
        item={item}
        className={cn(
          on && "border-primary ring-2 ring-primary",
          // There because something else in its group was found.
          !item.matches && !on && "opacity-50"
        )}
      />
      <span className="flex w-full min-w-0 flex-col">
        <span className="truncate text-sm font-medium">{tileName(item)}</span>
        <span className="truncate text-xs text-muted-foreground">
          {kind?.one ?? "File"}, {formatBytes(item.size)}
        </span>
      </span>
      {lookalike ? (
        <Badge variant="secondary">
          <CopyIcon />
          Near-duplicate
        </Badge>
      ) : null}
    </button>
  )
}
