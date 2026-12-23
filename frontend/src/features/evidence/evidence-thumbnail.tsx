import * as React from "react"
import {
  BracesIcon,
  FileIcon,
  FileTextIcon,
  GlobeIcon,
  ImageIcon,
  MusicIcon,
  PlayIcon,
  VideoIcon,
  type LucideIcon,
} from "lucide-react"

import type { EvidenceEntryOut } from "@/api/gen/types.gen"
import { cn } from "@/lib/utils"
import type { EvidenceKind } from "./groups"

const ICON: Record<EvidenceKind, LucideIcon> = {
  image: ImageIcon,
  video: VideoIcon,
  audio: MusicIcon,
  page: GlobeIcon,
  text: FileTextIcon,
  document: FileIcon,
  other: BracesIcon,
}

export function thumbnailUrl(sha256: string, caseId: string): string {
  return `/api/evidence/${sha256}/thumbnail?case_id=${encodeURIComponent(caseId)}`
}

/** An item at a glance: its small picture, the start of its text, or a sign of what it is. */
export function EvidenceThumbnail({
  item,
  className,
}: {
  item: EvidenceEntryOut
  className?: string
}) {
  // The API makes the picture when it is asked for, which can still fail.
  const [failed, setFailed] = React.useState(false)
  const Icon = ICON[item.kind]
  const picture = item.thumbnail && !failed
  const read = item.transform?.op === "ocr" && item.text_length === 0
  return (
    <span
      className={cn(
        "relative block h-28 w-full overflow-hidden rounded-lg border",
        picture ? "bg-media" : "bg-card",
        className
      )}
    >
      {picture ? (
        <>
          <img
            src={thumbnailUrl(item.sha256, item.case_id)}
            alt=""
            loading="lazy"
            draggable={false}
            onError={() => setFailed(true)}
            className={cn(
              "size-full object-cover",
              // A page's screenshot is tall, and its top says which page it is.
              item.origin === "capture" && "object-top"
            )}
          />
          {item.kind === "video" ? (
            <span
              aria-hidden="true"
              className="dark absolute bottom-1.5 left-1.5 grid size-6 place-items-center rounded-full bg-background/80 text-foreground"
            >
              <PlayIcon className="size-3" />
            </span>
          ) : null}
        </>
      ) : item.excerpt?.trim() ? (
        <span className="block px-3 py-2">
          <span className="line-clamp-5 font-mono text-xs leading-normal break-words whitespace-pre-line text-text-secondary">
            {item.excerpt.trim()}
          </span>
        </span>
      ) : read ? (
        <span className="block px-3 py-2 font-mono text-xs text-muted-foreground">
          No text found
        </span>
      ) : (
        <span className="grid size-full place-items-center text-muted-foreground">
          <Icon aria-hidden="true" className="size-6" />
        </span>
      )}
    </span>
  )
}
