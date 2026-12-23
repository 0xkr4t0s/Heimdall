import * as React from "react"
import {
  infiniteQueryOptions,
  keepPreviousData,
  useInfiniteQuery,
  useQuery,
} from "@tanstack/react-query"
import { FileIcon } from "lucide-react"

import { ApiError, errorMessage } from "@/api/errors"
import {
  getEvidenceOptions,
  listEvidenceInfiniteQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { listEvidence } from "@/api/gen/sdk.gen"
import type { EvidenceOut, ListEvidenceData } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { shortHash } from "@/lib/format"

export type EvidenceKind = NonNullable<
  NonNullable<ListEvidenceData["query"]>["kind"]
>[number]

const SHOWN = 30

function filesOptions(caseId: string, q: string, kind: EvidenceKind[]) {
  const path = { case_id: caseId }
  const query = {
    limit: SHOWN,
    ...(q ? { q } : {}),
    ...(kind.length ? { kind } : {}),
  }
  return infiniteQueryOptions({
    queryKey: listEvidenceInfiniteQueryKey({ path, query }),
    queryFn: async ({ pageParam, signal }) =>
      (
        await listEvidence({
          path,
          query: pageParam ? { ...query, cursor: pageParam } : query,
          signal,
          throwOnError: true,
        })
      ).data,
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? null,
  })
}

const nameOf = (item: EvidenceOut) =>
  item.original_name ?? item.source_url ?? shortHash(item.sha256)

/** Picks a file of the case for a form, so that nobody types a hash (UI-011). */
export function EvidencePicker({
  id,
  label,
  caseId,
  kinds,
  value,
  onChange,
}: {
  id: string
  label: string
  caseId: string
  /** What the field takes, listed first; empty for any file. */
  kinds: EvidenceKind[]
  value: string | undefined
  onChange: (sha256: string | undefined) => void
}) {
  const [text, setText] = React.useState("")
  const [every, setEvery] = React.useState(false)
  const [changing, setChanging] = React.useState(false)
  const field = React.useRef<HTMLDivElement>(null)
  const q = React.useDeferredValue(text.trim()).slice(0, 200)
  const picking = !value || changing
  const files = useInfiniteQuery({
    ...filesOptions(caseId, q, every ? [] : kinds),
    enabled: picking,
    placeholderData: keepPreviousData,
  })
  const items = files.data?.pages.flatMap((p) => p.items) ?? []

  // The focus follows the operator's own click, from the list to the chosen file and back.
  const moved = React.useRef(false)
  React.useEffect(() => {
    if (!moved.current) return
    moved.current = false
    field.current?.querySelector<HTMLElement>("input, button")?.focus()
  }, [picking])
  const turn = (change: boolean) => {
    moved.current = true
    setChanging(change)
  }

  if (!picking)
    return (
      <div
        ref={field}
        className="flex items-center gap-3 rounded-md border border-input p-2"
      >
        <Chosen caseId={caseId} sha256={value} />
        <Button
          id={id}
          type="button"
          size="sm"
          variant="outline"
          aria-label={`Change ${label}`}
          onClick={() => turn(true)}
        >
          Change
        </Button>
      </div>
    )
  return (
    <div ref={field} className="flex flex-col gap-2">
      <Input
        id={id}
        type="search"
        value={text}
        placeholder="Search names and text"
        autoComplete="off"
        onChange={(e) => setText(e.target.value)}
        // Enter would send the form the field is in.
        onKeyDown={(e) => {
          if (e.key === "Enter") e.preventDefault()
        }}
      />
      <div className="max-h-56 overflow-y-auto rounded-md border border-input">
        {files.isError && !files.data ? (
          <p className="p-3 text-sm text-destructive">
            {errorMessage(files.error)}
          </p>
        ) : files.isPending ? (
          <Skeleton className="m-2 h-10" />
        ) : items.length ? (
          <ul aria-label="Files of the case" className="divide-y">
            {items.map((item) => (
              <li key={item.sha256}>
                <button
                  type="button"
                  aria-pressed={item.sha256 === value}
                  className="flex w-full items-center gap-3 p-2 text-left outline-none hover:bg-muted focus-visible:bg-muted aria-pressed:bg-accent"
                  onClick={() => {
                    turn(false)
                    onChange(item.sha256)
                  }}
                >
                  <File item={item} />
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <p className="p-3 text-sm text-muted-foreground">
            {q
              ? "No file matches."
              : kinds.length && !every
                ? "The case has no file of this kind yet."
                : "The case has no files yet."}
          </p>
        )}
        {files.hasNextPage ? (
          <Button
            type="button"
            size="sm"
            variant="ghost"
            className="m-1"
            disabled={files.isFetchingNextPage}
            onClick={() => void files.fetchNextPage()}
          >
            Show more
          </Button>
        ) : null}
      </div>
      <div className="flex flex-wrap gap-2 empty:hidden">
        {kinds.length ? (
          <Button
            type="button"
            size="sm"
            variant="ghost"
            onClick={() => setEvery(!every)}
          >
            {every ? "Show only what fits" : "Show every file"}
          </Button>
        ) : null}
        {value ? (
          <>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={() => turn(false)}
            >
              Keep the chosen file
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={() => {
                setChanging(false)
                onChange(undefined)
              }}
            >
              Choose none
            </Button>
          </>
        ) : null}
      </div>
    </div>
  )
}

function Chosen({ caseId, sha256 }: { caseId: string; sha256: string }) {
  const item = useQuery(
    getEvidenceOptions({ path: { sha256 }, query: { case_id: caseId } })
  )
  if (item.data) return <File item={item.data} />
  return (
    <span className="min-w-0 flex-1 text-base">
      {item.error instanceof ApiError && item.error.status === 404
        ? "This file isn't in the case"
        : shortHash(sha256)}
    </span>
  )
}

function File({ item }: { item: EvidenceOut }) {
  return (
    <>
      <Thumbnail item={item} />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="truncate text-base" title={nameOf(item)}>
          {nameOf(item)}
        </span>
        <span className="text-xs text-muted-foreground">
          <Time value={item.captured_at} />
        </span>
      </span>
    </>
  )
}

/** The stored small picture, or a plain file where there is none (a video may have a keyframe). */
function Thumbnail({ item }: { item: EvidenceOut }) {
  const [none, setNone] = React.useState(
    !(item.mime.startsWith("image/") ? item.phash : /^video\//.test(item.mime))
  )
  return (
    <span className="flex h-9 w-12 shrink-0 items-center justify-center overflow-hidden rounded-sm bg-media text-muted-foreground">
      {none ? (
        <FileIcon className="size-4" />
      ) : (
        <img
          src={`/api/evidence/${item.sha256}/thumbnail?case_id=${encodeURIComponent(item.case_id)}`}
          alt=""
          loading="lazy"
          className="size-full object-cover object-top"
          onError={() => setNone(true)}
        />
      )}
    </span>
  )
}
