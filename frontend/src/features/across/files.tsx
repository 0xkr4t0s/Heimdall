import * as React from "react"
import { useQueries } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { FilmIcon, ImageIcon } from "lucide-react"

import { getEvidenceOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { AcrossCase, EvidenceOut } from "@/api/gen/types.gen"
import { Skeleton } from "@/components/ui/skeleton"
import { evidenceUrl } from "@/features/search/model"
import { shortHash } from "@/lib/format"
import type { FileRef } from "./model"
import { Section, useSome } from "./parts"

/** Files whose details are read. The rest are behind the values that cite them. */
const MAX_FILES = 60
const MEDIA_SHOWN = 8
const OTHERS_SHOWN = 5

type Known = { file: FileRef; item: EvidenceOut }

// The pictures and videos of the thing in every case, then the other files that say something.
export function Files({
  files,
  loading,
  error,
  cases,
}: {
  files: FileRef[]
  loading: boolean
  /** Why the files of what it is linked to couldn't be looked for. */
  error: string | null
  cases: Map<string, AcrossCase>
}) {
  const read = files.slice(0, MAX_FILES)
  const details = useQueries({
    queries: read.map((f) =>
      getEvidenceOptions({
        path: { sha256: f.sha256 },
        query: { case_id: f.caseId },
      })
    ),
  })
  const pending = loading || details.some((d) => d.isPending)
  const known = read.flatMap((file, i): Known[] => {
    const item = details[i].data
    return item ? [{ file, item }] : []
  })
  const gone = pending ? 0 : read.length - known.length
  const isMedia = (k: Known) => /^(image|video)\//.test(k.item.mime)
  const media = useSome(known.filter(isMedia), MEDIA_SHOWN)
  const others = useSome(
    known.filter((k) => !isMedia(k)),
    OTHERS_SHOWN
  )
  const title = (id: string) => cases.get(id)?.title ?? "Another case"
  return (
    <Section title="Media and files" count={pending ? undefined : files.length}>
      {error ? (
        <p role="alert" className="text-destructive">
          Couldn&apos;t look for the files of what it is linked to: {error}
        </p>
      ) : null}
      {pending ? (
        <Skeleton className="h-24" />
      ) : known.length === 0 && !error ? (
        <p className="text-muted-foreground">
          No picture, video or other file is tied to it.
        </p>
      ) : null}
      {media.shown.length ? (
        <ul
          aria-label="Media"
          className="grid grid-cols-[repeat(auto-fill,minmax(10rem,1fr))] gap-3"
        >
          {media.shown.map((k) => (
            <li key={`${k.file.caseId}:${k.file.sha256}`} className="min-w-0">
              <Link
                to="/cases/$caseId/evidence"
                params={{ caseId: k.file.caseId }}
                search={{ sha: k.file.sha256 }}
                className="flex flex-col gap-1 hover:underline"
              >
                <Preview {...k} />
                <span className="truncate text-base">{nameOf(k.item)}</span>
              </Link>
              <p className="truncate text-sm text-muted-foreground">
                {whyOf(k)}
              </p>
              <p className="truncate text-sm text-muted-foreground">
                {title(k.file.caseId)}
              </p>
            </li>
          ))}
        </ul>
      ) : null}
      {media.more}
      {others.shown.length ? (
        <ul aria-label="Other files" className="flex flex-col gap-1.5">
          {others.shown.map((k) => (
            <li
              key={`${k.file.caseId}:${k.file.sha256}`}
              className="flex min-w-0 flex-wrap gap-x-3 text-sm text-muted-foreground"
            >
              <Link
                to="/cases/$caseId/evidence"
                params={{ caseId: k.file.caseId }}
                search={{ sha: k.file.sha256 }}
                className="max-w-full truncate text-base text-accent-foreground hover:underline"
              >
                {nameOf(k.item)}
              </Link>
              <span>{whyOf(k)}</span>
              <span>{title(k.file.caseId)}</span>
            </li>
          ))}
        </ul>
      ) : null}
      {others.more}
      {gone > 0 ? (
        <p className="text-sm text-muted-foreground">
          {gone} {gone === 1 ? "file" : "files"} could not be read or{" "}
          {gone === 1 ? "was" : "were"} deleted.
        </p>
      ) : null}
      {files.length > MAX_FILES ? (
        <p className="text-sm text-muted-foreground">
          The first {MAX_FILES} are looked at here. The others are linked from
          the values and links that cite them.
        </p>
      ) : null}
    </Section>
  )
}

/** An image's entity is mostly called what the file is; once is enough. */
const whyOf = ({ file, item }: Known) =>
  file.why === `Linked: ${item.original_name}` ? "Linked" : file.why

const nameOf = (item: EvidenceOut) =>
  item.original_name || `${item.mime} ${shortHash(item.sha256)}`

function Preview({ file, item }: Known) {
  const [broken, setBroken] = React.useState(false)
  const Icon = item.mime.startsWith("video/") ? FilmIcon : ImageIcon
  return (
    <span className="flex h-28 w-full items-center justify-center overflow-hidden rounded-lg bg-media text-white/70">
      {item.mime.startsWith("image/") && !broken ? (
        <img
          src={evidenceUrl(file.sha256, file.caseId)}
          alt=""
          loading="lazy"
          onError={() => setBroken(true)}
          className="size-full object-contain"
        />
      ) : (
        <Icon aria-hidden="true" className="size-6" />
      )}
    </span>
  )
}
