import * as React from "react"
import { useInfiniteQuery, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { SearchIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import { listCasesOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { SearchHit } from "@/api/gen/types.gen"
import { searchInfiniteOptions } from "@/api/infinite"
import { PageHeader } from "@/components/page-header"
import { Segmented } from "@/components/segmented"
import { Time } from "@/components/time"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { EvidenceLink } from "@/features/evidence/evidence-link"

export type HitKind = SearchHit["kind"]
export type SearchParams = { q?: string; case?: string; kind?: HitKind }

const KINDS: { value: HitKind | "all"; label: string }[] = [
  { value: "all", label: "Everything" },
  { value: "entity", label: "Entities" },
  { value: "note", label: "Notes" },
  { value: "evidence", label: "Evidence text" },
  { value: "result", label: "Job results" },
]
const ALL_CASES = "all"

// Entity schemata in the operator's words; any other schema is "Entity".
const SCHEMA_LABEL: Record<string, string> = {
  HdWebResult: "Web result",
  HyperText: "Web page",
  HdDomain: "Domain",
  HdIpAddress: "IP address",
  UserAccount: "Account",
  Person: "Person",
  Company: "Company",
  Organization: "Organisation",
  Vessel: "Vessel",
  HdAirplane: "Aircraft",
}

/** What the hit is, in the operator's words (12 §9). */
export function hitLabel(hit: SearchHit): string {
  if (hit.kind === "entity")
    return SCHEMA_LABEL[hit.entity_schema ?? ""] ?? "Entity"
  if (hit.kind === "note") return "Note"
  if (hit.kind === "result") return "Job result"
  if (hit.op === "ocr") return "OCR text"
  if (hit.op === "transcribe") return "Transcript"
  if (hit.mime === "text/html" || hit.mime === "application/xhtml+xml")
    return "Page text"
  return "Text file"
}

// CORE-007: one search over entities, notes, OCR text, transcripts, page text and job results.
// Snippets arrive as plain and matched runs; nothing found here is ever rendered as HTML.
export function GlobalSearchPage({
  params,
  onParamsChange,
}: {
  params: SearchParams
  onParamsChange: (next: SearchParams) => void
}) {
  const q = params.q?.trim() ?? ""
  const cases = useQuery(listCasesOptions())
  const results = useInfiniteQuery({
    ...searchInfiniteOptions({
      q,
      ...(params.case ? { case_id: params.case } : {}),
      ...(params.kind ? { kind: [params.kind] } : {}),
    }),
    enabled: q.length > 0,
  })
  const hits = results.data?.pages.flatMap((p) => p.items) ?? []
  const caseItems = [
    { value: ALL_CASES, label: "All cases" },
    ...(cases.data?.items ?? []).map((c) => ({ value: c.id, label: c.title })),
  ]

  return (
    <>
      <PageHeader
        title="Search"
        description="Entities, notes, OCR text, transcripts, captured pages and job results, across every case."
      />
      <div className="flex w-full max-w-[1100px] flex-col gap-5 px-6 py-7 md:px-10">
        <form
          role="search"
          className="flex flex-wrap items-center gap-2.5"
          onSubmit={(e) => {
            e.preventDefault()
            const words = new FormData(e.currentTarget).get("q")
            onParamsChange({
              ...params,
              q: typeof words === "string" && words.trim() ? words : undefined,
            })
          }}
        >
          <Input
            type="search"
            aria-label="Search for"
            placeholder='Words, "a phrase", or, -not'
            className="h-9 min-w-[16rem] flex-1"
            name="q"
            key={q}
            defaultValue={q}
          />
          <Select
            items={caseItems}
            value={params.case ?? ALL_CASES}
            onValueChange={(value) =>
              onParamsChange({
                ...params,
                case: value && value !== ALL_CASES ? String(value) : undefined,
              })
            }
          >
            <SelectTrigger aria-label="Case" className="h-9 min-w-44">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {caseItems.map((item) => (
                <SelectItem key={item.value} value={item.value}>
                  {item.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button type="submit" className="h-9">
            <SearchIcon />
            Search
          </Button>
        </form>
        <Segmented
          label="Show"
          value={params.kind ?? "all"}
          options={KINDS}
          onChange={(kind) =>
            onParamsChange({
              ...params,
              kind: kind === "all" ? undefined : kind,
            })
          }
        />
        {!q ? (
          <p className="text-muted-foreground">
            Search for a name, a handle, a place or any words seen in a frame or
            heard in a video.
          </p>
        ) : results.isPending ? (
          <Skeleton className="h-32" />
        ) : results.isError ? (
          <p className="text-destructive">{errorMessage(results.error)}</p>
        ) : hits.length === 0 ? (
          <p className="text-muted-foreground">
            Nothing matches “{q}”. Try fewer words, or search all cases.
          </p>
        ) : (
          <ol className="flex flex-col gap-3" aria-label="Results">
            {hits.map((hit) => (
              <li key={`${hit.kind}:${hit.case_id}:${hit.id}`}>
                <HitCard hit={hit} />
              </li>
            ))}
          </ol>
        )}
        {results.hasNextPage ? (
          <Button
            variant="outline"
            className="self-start"
            disabled={results.isFetchingNextPage}
            onClick={() => void results.fetchNextPage()}
          >
            Show more results
          </Button>
        ) : null}
      </div>
    </>
  )
}

function HitCard({ hit }: { hit: SearchHit }) {
  return (
    <article className="flex flex-col gap-2 rounded-xl border bg-card p-4">
      <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-sm text-muted-foreground">
        <Badge variant="secondary">{hitLabel(hit)}</Badge>
        <HitLink hit={hit} />
        <span>in {hit.case_title}</span>
        <Time value={hit.ts} className="ml-auto" />
      </div>
      <p className="text-base leading-relaxed text-text-secondary">
        {hit.snippet.map((part, i) =>
          part.match ? (
            <mark
              key={i}
              className="rounded-sm bg-primary/15 px-0.5 font-semibold text-foreground"
            >
              {part.text}
            </mark>
          ) : (
            <React.Fragment key={i}>{part.text}</React.Fragment>
          )
        )}
      </p>
    </article>
  )
}

function HitLink({ hit }: { hit: SearchHit }) {
  const sourceTitle = useSourceTitle()
  const className = "font-semibold text-foreground hover:underline"
  const params = { caseId: hit.case_id }
  if (hit.kind === "entity")
    return (
      <Link
        to="/entities/$entityId"
        params={{ entityId: hit.id }}
        className={className}
      >
        {hit.title}
      </Link>
    )
  if (hit.kind === "note")
    return (
      <Link to="/cases/$caseId/notes" params={params} className={className}>
        {hit.title || "Untitled note"}
      </Link>
    )
  if (hit.kind === "evidence")
    return (
      <EvidenceLink caseId={hit.case_id} sha256={hit.id} className={className}>
        {hit.title}
      </EvidenceLink>
    )
  return hit.job_id ? (
    <Link
      to="/cases/$caseId/jobs/$jobId"
      params={{ ...params, jobId: hit.job_id }}
      className={className}
    >
      {hit.title}
      {hit.adapter ? ` from ${sourceTitle(hit.adapter)}` : ""}
    </Link>
  ) : (
    <span className={className}>{hit.title}</span>
  )
}
