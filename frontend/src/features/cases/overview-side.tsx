import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { FileIcon } from "lucide-react"

import {
  listEvidenceOptions,
  listNotesOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { cn } from "@/lib/utils"
import { CouldNotLoad, OverviewSection, quietLink } from "./overview-parts"

/** The small picture of an evidence item, or a file's sign where it has none. */
export function Thumbnail({
  caseId,
  sha256,
  alt = "",
  className,
}: {
  caseId: string
  sha256: string
  alt?: string
  className?: string
}) {
  const [missing, setMissing] = React.useState<string>()
  if (missing === sha256)
    return (
      <span
        role={alt ? "img" : undefined}
        aria-label={alt || undefined}
        aria-hidden={alt ? undefined : true}
        className={cn(
          "flex items-center justify-center bg-secondary text-muted-foreground",
          className
        )}
      >
        <FileIcon className="size-5" />
      </span>
    )
  return (
    <img
      // A video's picture is a frame kept in this case.
      src={`/api/evidence/${sha256}/thumbnail?case_id=${encodeURIComponent(caseId)}`}
      alt={alt}
      loading="lazy"
      onError={() => setMissing(sha256)}
      className={cn("bg-media object-cover object-top", className)}
    />
  )
}

const PICTURES = 3
/** Small result pictures a reverse search fetched, which would crowd out everything else. */
const RESULT_PICTURES = "media_thumbs"

/** Whether an item may have a small picture; a video has one once frames were taken from it. */
const mayHavePicture = (e: EvidenceOut) =>
  e.phash !== null || e.mime.startsWith("video/")

// UI-013, UI-010: the newest evidence as pictures. A click opens one over the page.
export function NewestEvidence({
  caseId,
  total,
}: {
  caseId: string
  /** How many items the case has, "200+" when they weren't all counted. */
  total: string | undefined
}) {
  const pictures = useQuery(
    listEvidenceOptions({
      path: { case_id: caseId },
      query: { kind: ["image", "video"], limit: 60 },
    })
  )
  const newest = (pictures.data?.items ?? [])
    .filter((e) => e.adapter !== RESULT_PICTURES && mayHavePicture(e))
    .slice(0, PICTURES)
  if (pictures.isError && !pictures.data)
    return (
      <OverviewSection title="Newest evidence">
        <CouldNotLoad what="the newest evidence" error={pictures.error} />
      </OverviewSection>
    )
  if (!total || total === "0" || !pictures.data) return null
  const all = (
    <Link
      to="/cases/$caseId/evidence"
      params={{ caseId }}
      className={
        newest.length
          ? "flex items-center justify-center rounded-lg border p-2 text-center text-sm text-muted-foreground hover:bg-accent"
          : quietLink
      }
    >
      {total === "1" ? "Open the 1 item" : `All ${total} items`}
    </Link>
  )
  return (
    <OverviewSection title="Newest evidence">
      {newest.length ? (
        <div className="grid grid-cols-2 gap-2">
          {newest.map((e) => (
            <EvidenceLink
              key={e.sha256}
              caseId={caseId}
              sha256={e.sha256}
              title={e.original_name ?? undefined}
              className="overflow-hidden rounded-lg outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
            >
              <Thumbnail
                caseId={caseId}
                sha256={e.sha256}
                alt={e.original_name || e.source_url || "Picture"}
                className="aspect-3/2 w-full"
              />
            </EvidenceLink>
          ))}
          {all}
        </div>
      ) : (
        <p>{all}</p>
      )}
    </OverviewSection>
  )
}

// CORE-010: the note written last, shown as plain text like everywhere else.
export function LastNote({ caseId }: { caseId: string }) {
  const notes = useQuery(listNotesOptions({ path: { case_id: caseId } }))
  if (notes.isError && !notes.data)
    return (
      <OverviewSection title="Your last note">
        <CouldNotLoad what="the notes" error={notes.error} />
      </OverviewSection>
    )
  const note = notes.data?.items[0]
  if (!note) return null
  return (
    <OverviewSection title="Your last note">
      <p className="line-clamp-6 break-words whitespace-pre-wrap">
        {note.body_md}
      </p>
      <p className="text-sm text-muted-foreground">
        <Time value={note.created_at} />{" "}
        <Link
          to="/cases/$caseId/notes"
          params={{ caseId }}
          className={cn("ml-2", quietLink)}
        >
          All notes
        </Link>
      </p>
    </OverviewSection>
  )
}
