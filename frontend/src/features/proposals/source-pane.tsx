import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import { ApiError, errorMessage } from "@/api/errors"
import {
  evidenceTextOptions,
  listEvidenceGroupsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceEntryOut, EvidenceOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { evidenceUrl } from "@/features/search/model"
import { cn } from "@/lib/utils"
import {
  citationOf,
  markedText,
  PART,
  partWith,
  STEP,
  type Entry,
  type Segment,
  type Statement,
} from "./model"
import { shortUrl, sourceName, useSource } from "./source"

/** Other pictures of the same source shown under its text. */
const PICTURES_SHOWN = 2

/** What the chosen value was read from, with its passage marked (UI-014). */
export function SourcePane({
  caseId,
  sha256,
  entry,
  statement,
  entries,
  onPick,
}: {
  caseId: string
  sha256: string | null
  entry: Entry
  /** The chosen value. */
  statement: Statement
  /** Everything in the list: those named in this source are marked. */
  entries: Entry[]
  onPick: (id: string) => void
}) {
  const source = useSource(caseId, sha256)
  const { quote } = citationOf(statement)
  if (sha256 === null)
    return (
      <Pane title="No source on record">
        <p className="text-text-secondary">
          Nothing says which evidence this value was read from.
        </p>
        <Quote text={quote} />
      </Pane>
    )
  if (source.error instanceof ApiError && source.error.status === 404)
    return (
      <Pane title="The source isn't in the case any more">
        <p className="text-text-secondary">
          The file was deleted. Its hash and the reason are in the audit log.
          What the model quoted from it is still here.
        </p>
        <Quote text={quote} />
        <p className="font-mono text-xs break-all text-muted-foreground">
          {sha256}
        </p>
      </Pane>
    )
  if (source.isError)
    return (
      <Pane title="The source couldn't be read">
        <Failed
          error={source.error}
          onRetry={() => void source.refetch()}
          quote={quote}
        />
      </Pane>
    )
  if (!source.data)
    return (
      <div
        role="status"
        aria-label="Loading the source"
        className="flex flex-col gap-4"
      >
        <Skeleton className="h-8 w-1/2" />
        <Skeleton className="h-64 w-full" />
      </div>
    )
  const item = source.data
  return (
    <Pane
      title={sourceName(item)}
      about={
        <>
          {item.source_url && item.original_name ? (
            <>From {shortUrl(item.source_url)}, captured </>
          ) : (
            "Captured "
          )}
          <Time value={item.captured_at} />
        </>
      }
      action={
        <EvidenceLink
          caseId={caseId}
          sha256={sha256}
          className={cn(buttonVariants({ variant: "outline", size: "sm" }))}
        >
          Open the evidence
        </EvidenceLink>
      }
    >
      {item.mime.startsWith("image/") ? (
        <>
          <Picture
            item={item}
            alt={`The picture this was read from: ${sourceName(item)}`}
          />
          <Quote text={quote} label="Read from the picture" />
        </>
      ) : (
        <SourceText
          key={sha256}
          item={item}
          entry={entry}
          statement={statement}
          entries={entries}
          onPick={onPick}
        />
      )}
      <SameSource key={`same-${sha256}`} item={item} />
    </Pane>
  )
}

function Pane({
  title,
  about,
  action,
  children,
}: {
  title: string
  about?: React.ReactNode
  action?: React.ReactNode
  children: React.ReactNode
}) {
  return (
    <div className="flex min-w-0 flex-col gap-4">
      <header className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="flex min-w-0 flex-wrap items-baseline gap-x-3">
          <h2 className="text-base font-semibold break-all">{title}</h2>
          {about ? (
            <p className="text-sm break-all text-muted-foreground">{about}</p>
          ) : null}
        </div>
        {action}
      </header>
      {children}
    </div>
  )
}

/** The model's quote on its own, where the passage can't be shown in its place. */
function Quote({ text, label }: { text?: string; label?: string }) {
  if (!text) return null
  return (
    <figure className="flex flex-col gap-1">
      {label ? (
        <figcaption className="text-sm text-muted-foreground">
          {label}
        </figcaption>
      ) : null}
      <blockquote className="border-l-2 border-ai/40 pl-3 break-words whitespace-pre-wrap">
        “{text}”
      </blockquote>
    </figure>
  )
}

function Failed({
  error,
  onRetry,
  quote,
}: {
  error: unknown
  onRetry: () => void
  quote?: string
}) {
  return (
    <div role="alert" className="flex flex-col items-start gap-3">
      <p className="break-words text-destructive">{errorMessage(error)}</p>
      <Quote text={quote} />
      <Button variant="outline" size="sm" onClick={onRetry}>
        Try again
      </Button>
    </div>
  )
}

function SourceText({
  item,
  entry,
  statement,
  entries,
  onPick,
}: {
  item: EvidenceOut
  entry: Entry
  statement: Statement
  entries: Entry[]
  onPick: (id: string) => void
}) {
  const cite = citationOf(statement)
  // A long text comes in parts: the one the value is in, until the operator turns to another.
  const [turned, setTurned] = React.useState<{ to: number; at: number }>()
  const offset = turned?.at === statement.id ? turned.to : partWith(cite.start)
  const turn = (to: number) => setTurned({ to, at: statement.id })
  const part = useQuery({
    ...evidenceTextOptions({
      path: { sha256: item.sha256 },
      query: { case_id: item.case_id, offset, limit: PART },
    }),
    // What is stored of an item doesn't change.
    staleTime: Infinity,
  })
  const text = part.data?.text ?? ""
  const { segments, passage } = React.useMemo(
    () =>
      markedText({
        text,
        offset,
        sha256: item.sha256,
        entries,
        chosen: { entry, statement },
      }),
    [text, offset, item.sha256, entries, entry, statement]
  )

  // The passage comes into view with the value that cites it.
  const box = React.useRef<HTMLDivElement>(null)
  const shown = passage?.start
  React.useEffect(() => {
    const frame = box.current
    const at = frame?.querySelector<HTMLElement>("[data-passage]")
    if (!frame || !at) return
    const top =
      at.getBoundingClientRect().top - frame.getBoundingClientRect().top
    if (top < 0 || top > frame.clientHeight - 60)
      frame.scrollTop += top - frame.clientHeight / 3
  }, [statement.id, shown, text])

  if (part.isError)
    return (
      <Failed
        error={part.error}
        onRetry={() => void part.refetch()}
        quote={cite.quote}
      />
    )
  if (!part.data)
    return (
      <Skeleton role="status" aria-label="Loading the text" className="h-64" />
    )
  if (!part.data.length)
    return (
      <>
        <p className="text-text-secondary">
          No text is stored for this file. Open the evidence to see the file
          itself.
        </p>
        <Quote text={cite.quote} />
      </>
    )

  const { length, next_offset: more } = part.data
  return (
    <>
      <div
        ref={box}
        role="region"
        aria-label="Text of the source"
        // It scrolls, so it has to take the focus for the arrow keys.
        tabIndex={0}
        className="max-h-[32rem] overflow-y-auto rounded-xl border bg-card px-6 py-5 leading-relaxed break-words whitespace-pre-wrap outline-none focus-visible:ring-2 focus-visible:ring-ring lg:max-h-[calc(100svh-15rem)]"
      >
        {segments.map((s, i) => (
          <TextPart key={i} segment={s} chosen={entry.id} onPick={onPick} />
        ))}
      </div>
      {passage ? null : (
        <>
          <p className="text-sm text-muted-foreground">
            {length > PART
              ? "The passage isn't in this part of the text."
              : cite.quote
                ? "The passage isn't in the stored text as the model quoted it."
                : "The model didn't quote a passage for this value."}
          </p>
          <Quote text={cite.quote} />
        </>
      )}
      {length > PART ? (
        <div className="flex flex-wrap items-center gap-2 text-sm text-muted-foreground">
          <Button
            variant="outline"
            size="sm"
            disabled={offset === 0}
            onClick={() => turn(Math.max(0, offset - STEP))}
          >
            Earlier part
          </Button>
          <Button
            variant="outline"
            size="sm"
            disabled={more === null}
            onClick={() => turn(offset + STEP)}
          >
            Later part
          </Button>
          <span>
            Characters {(offset + 1).toLocaleString("en")} to{" "}
            {Math.min(offset + PART, length).toLocaleString("en")} of{" "}
            {length.toLocaleString("en")}
          </span>
        </div>
      ) : null}
    </>
  )
}

function TextPart({
  segment: s,
  chosen,
  onPick,
}: {
  segment: Segment
  chosen: string
  onPick: (id: string) => void
}) {
  if (!s.passage && !s.value && !s.names) return s.text
  // Another proposal's name leads to it. For the mouse: the list has every one of them by key.
  const other = s.names !== null && s.names !== chosen ? s.names : null
  return (
    <mark
      data-passage={s.passage || undefined}
      data-value={s.value || undefined}
      data-names={s.names ?? undefined}
      onClick={other ? () => onPick(other) : undefined}
      className={cn(
        "bg-transparent text-inherit",
        s.passage && "bg-ai/10",
        s.value && "rounded-sm bg-ai/30 font-semibold",
        s.names && !s.value && "border-b border-dashed border-ai",
        other && "cursor-pointer hover:bg-ai/20"
      )}
    >
      {s.text}
    </mark>
  )
}

/** A picture whole; one much taller than wide, like the screenshot of a long page, from its top. */
function Picture({
  item,
  alt,
}: {
  item: Pick<EvidenceOut, "sha256" | "case_id">
  alt: string
}) {
  const [tall, setTall] = React.useState(false)
  const [broken, setBroken] = React.useState(false)
  if (broken)
    return (
      <p className="text-sm text-muted-foreground">
        This picture can&apos;t be shown here. Open the evidence to download it.
      </p>
    )
  return (
    <img
      src={evidenceUrl(item.sha256, item.case_id)}
      alt={alt}
      onLoad={(e) => {
        const { naturalHeight, naturalWidth } = e.currentTarget
        setTall(naturalHeight > 2 * naturalWidth)
      }}
      onError={() => setBroken(true)}
      className={cn(
        "max-h-[32rem] max-w-full self-start rounded-xl bg-media",
        tall ? "w-full object-cover object-top" : "object-contain"
      )}
    />
  )
}

/** The pictures that came in with the source: the page's screenshot, or what the text was read off. */
function SameSource({ item }: { item: EvidenceOut }) {
  const groups = useQuery(
    listEvidenceGroupsOptions({
      path: { case_id: item.case_id },
      query: { q: item.sha256, limit: 1 },
    })
  )
  const own = groups.data?.items.find((g) =>
    g.items.some((i) => i.sha256 === item.sha256)
  )
  const pictures =
    own?.items.filter((i) => i.kind === "image" && i.sha256 !== item.sha256) ??
    []
  if (!pictures.length) return null
  const more = pictures.length - PICTURES_SHOWN
  const readOff = (p: EvidenceEntryOut) =>
    p.sha256 === item.derived_from_sha256
      ? "which this text was read from"
      : item.source_url && p.source_url === item.source_url
        ? "on the same page"
        : "from the same source"
  return (
    <section aria-label="Pictures of the same source">
      <ul className="flex flex-col gap-4">
        {pictures.slice(0, PICTURES_SHOWN).map((p) => (
          <li key={p.sha256} className="flex flex-col gap-1.5">
            <Picture item={p} alt={sourceName(p)} />
            <EvidenceLink
              caseId={item.case_id}
              sha256={p.sha256}
              className="self-start text-sm break-all text-muted-foreground hover:text-foreground hover:underline"
            >
              {sourceName(p)}, {readOff(p)}
            </EvidenceLink>
          </li>
        ))}
      </ul>
      {more > 0 ? (
        <p className="pt-3 text-sm text-muted-foreground">
          And {more} more in Evidence
        </p>
      ) : null}
    </section>
  )
}
