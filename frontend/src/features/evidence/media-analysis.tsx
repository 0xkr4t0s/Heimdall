import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { CopyIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listEvidenceOptions,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"

// MV-007 and MV-016: metadata and OCR text are derived evidence items (media_metadata, media_ocr).
// This panel finds them by `derived_from`, shows them, and starts the job when there is none yet.

type Field = { tag: string; value: string }
type Stamp = {
  kind: "created" | "modified"
  tag: string
  value: string
  iso: string | null
  assumed_utc: boolean
}
type MetadataDoc = {
  summary: {
    gps: {
      latitude: number
      longitude: number
      altitude_m: number | null
      tag: string
    } | null
    gps_tags: Field[]
    device: Field[]
    software: Field[]
    timestamps: Stamp[]
  }
  exiftool: Record<string, unknown>
  ffprobe: Record<string, unknown> | null
}

const POLL_MS = 2500
const POLL_FOR_MS = 3 * 60_000

function contentUrl(item: EvidenceOut) {
  return new URL(
    `/api/evidence/${item.sha256}/content?case_id=${encodeURIComponent(item.case_id)}`,
    window.location.origin
  ).toString()
}

function useContent<T>(item: EvidenceOut | undefined, as: "json" | "text") {
  return useQuery({
    queryKey: ["evidence-content", item?.sha256, as],
    enabled: item !== undefined,
    staleTime: Infinity, // evidence never changes (05 §1)
    queryFn: async (): Promise<T> => {
      const r = await fetch(contentUrl(item!), { credentials: "same-origin" })
      if (!r.ok)
        throw new Error(`Could not load ${item!.original_name ?? "the file"}`)
      return (as === "json" ? r.json() : r.text()) as Promise<T>
    },
  })
}

function newest(items: EvidenceOut[], sha256: string, op: string) {
  return items.find(
    (i) => i.derived_from_sha256 === sha256 && i.transform?.op === op
  )
}

export function MediaAnalysis({ item }: { item: EvidenceOut }) {
  const queryClient = useQueryClient()
  const [waitingSince, setWaitingSince] = React.useState<number | null>(null)
  const derived = useQuery({
    ...listEvidenceOptions({
      path: { case_id: item.case_id },
      query: { derived_from: item.sha256, limit: 200 },
    }),
    refetchInterval: () =>
      waitingSince !== null && Date.now() - waitingSince < POLL_FOR_MS
        ? POLL_MS
        : false,
  })
  const items = derived.data?.items ?? []
  const metadata = newest(items, item.sha256, "metadata")
  const ocr = newest(items, item.sha256, "ocr")
  const isImage = item.mime.startsWith("image/")

  const start = useMutation({
    ...createJobMutation(),
    onSuccess: () => {
      setWaitingSince(Date.now())
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: item.case_id } }),
      })
      toast.success("Job started", {
        description: "Results appear here when it finishes.",
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const run = (adapter: string) =>
    start.mutate({
      path: { case_id: item.case_id },
      body: { adapters: [adapter], input: { evidence_sha256: item.sha256 } },
    })

  if (derived.isPending) return <Skeleton className="h-24 w-full" />

  return (
    <>
      <section
        aria-label="Metadata"
        className="flex flex-col gap-2.5 border-t pt-3.5"
      >
        <h3 className="text-sm font-semibold">Metadata</h3>
        {metadata ? (
          <MetadataView item={metadata} />
        ) : (
          <NotYet
            text="Not extracted yet."
            action="Extract metadata"
            busy={start.isPending}
            onClick={() => run("media_metadata")}
          />
        )}
      </section>
      {isImage ? (
        <section
          aria-label="Text in image"
          className="flex flex-col gap-2.5 border-t pt-3.5"
        >
          <h3 className="text-sm font-semibold">Text in image</h3>
          {ocr ? (
            <OcrView item={ocr} />
          ) : (
            <NotYet
              text="Not read yet."
              action="Find text"
              busy={start.isPending}
              onClick={() => run("media_ocr")}
            />
          )}
        </section>
      ) : null}
    </>
  )
}

function NotYet({
  text,
  action,
  busy,
  onClick,
}: {
  text: string
  action: string
  busy: boolean
  onClick: () => void
}) {
  return (
    <div className="flex items-center justify-between gap-3">
      <span className="text-[13px] text-muted-foreground">{text}</span>
      <Button variant="outline" size="sm" disabled={busy} onClick={onClick}>
        {action}
      </Button>
    </div>
  )
}

function copy(text: string) {
  void navigator.clipboard
    ?.writeText(text)
    .then(() => toast.success("Copied"))
    .catch(() => toast.error("Could not copy"))
}

function MetadataView({ item }: { item: EvidenceOut }) {
  const doc = useContent<MetadataDoc>(item, "json")
  const [showAll, setShowAll] = React.useState(false)
  const [filter, setFilter] = React.useState("")
  if (doc.isPending) return <Skeleton className="h-20 w-full" />
  if (doc.isError)
    return <p className="text-[13px] text-destructive">{doc.error.message}</p>
  const { summary, exiftool } = doc.data
  const gps = summary.gps
  const tags = Object.entries(exiftool)
  const needle = filter.trim().toLowerCase()
  const shown = needle
    ? tags.filter(
        ([k, v]) =>
          k.toLowerCase().includes(needle) ||
          String(v).toLowerCase().includes(needle)
      )
    : tags
  const nothing =
    !gps &&
    summary.device.length === 0 &&
    summary.software.length === 0 &&
    summary.timestamps.length === 0

  return (
    <div className="flex flex-col gap-3 text-[13px]">
      {nothing ? (
        <p className="text-muted-foreground">
          No location, device, software or dates in this file.
        </p>
      ) : null}
      {gps ? (
        <Group title="Location">
          <div className="flex items-center gap-2">
            <span className="font-mono text-xs">
              {gps.latitude.toFixed(6)}, {gps.longitude.toFixed(6)}
              {gps.altitude_m !== null ? `, ${gps.altitude_m} m` : ""}
            </span>
            <Button
              variant="ghost"
              size="icon-xs"
              aria-label="Copy coordinates"
              onClick={() => copy(`${gps.latitude}, ${gps.longitude}`)}
            >
              <CopyIcon />
            </Button>
          </div>
          <Tag>{gps.tag}</Tag>
          {summary.gps_tags.length > 1 ? (
            <details className="text-xs text-muted-foreground">
              <summary className="cursor-pointer">
                All {summary.gps_tags.length} location tags
              </summary>
              <Fields fields={summary.gps_tags} />
            </details>
          ) : null}
        </Group>
      ) : null}
      {summary.device.length ? (
        <Group title="Device and owner">
          <Fields fields={summary.device} />
        </Group>
      ) : null}
      {summary.software.length ? (
        <Group title="Software">
          <Fields fields={summary.software} />
        </Group>
      ) : null}
      {summary.timestamps.length ? (
        <Group title="Created and modified">
          <ul className="flex flex-col gap-1">
            {summary.timestamps.map((t) => (
              <li key={t.tag} className="grid grid-cols-[1fr_auto] gap-x-2">
                <span className="font-mono text-xs break-all">
                  {t.iso ?? t.value}
                  {t.assumed_utc ? (
                    <span className="text-muted-foreground">
                      {" "}
                      (UTC by format)
                    </span>
                  ) : null}
                </span>
                <span className="text-xs text-muted-foreground">{t.kind}</span>
                <Tag>{t.tag}</Tag>
              </li>
            ))}
          </ul>
        </Group>
      ) : null}
      <Button
        variant="ghost"
        size="sm"
        className="self-start"
        onClick={() => setShowAll((s) => !s)}
      >
        {showAll ? "Hide tags" : `All ${tags.length} tags`}
      </Button>
      {showAll ? (
        <div className="flex flex-col gap-2">
          <Input
            aria-label="Filter tags"
            placeholder="Filter tags"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />
          <dl className="grid max-h-80 grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-x-3 gap-y-1 overflow-y-auto font-mono text-xs">
            {shown.map(([k, v]) => (
              <React.Fragment key={k}>
                <dt className="break-all text-muted-foreground">{k}</dt>
                <dd className="break-all">
                  {typeof v === "string" ? v : JSON.stringify(v)}
                </dd>
              </React.Fragment>
            ))}
          </dl>
        </div>
      ) : null}
    </div>
  )
}

function Group({
  title,
  children,
}: {
  title: string
  children: React.ReactNode
}) {
  return (
    <div className="flex flex-col gap-1">
      <h4 className="text-xs font-medium text-muted-foreground uppercase">
        {title}
      </h4>
      {children}
    </div>
  )
}

function Tag({ children }: { children: React.ReactNode }) {
  return (
    <span className="col-span-2 font-mono text-[11px] text-muted-foreground">
      {children}
    </span>
  )
}

function Fields({ fields }: { fields: Field[] }) {
  return (
    <ul className="flex flex-col gap-1">
      {fields.map((f) => (
        <li key={f.tag} className="flex flex-col">
          <span className="break-words">{f.value}</span>
          <Tag>{f.tag}</Tag>
        </li>
      ))}
    </ul>
  )
}

function OcrView({ item }: { item: EvidenceOut }) {
  const text = useContent<string>(item, "text")
  const languages = (
    item.transform?.params as { languages?: string[] } | undefined
  )?.languages
  if (text.isPending) return <Skeleton className="h-16 w-full" />
  if (text.isError)
    return <p className="text-[13px] text-destructive">{text.error.message}</p>
  return (
    <div className="flex flex-col gap-2">
      <div className="max-h-64 overflow-y-auto rounded-md bg-muted px-3 py-2 text-[13px] leading-relaxed">
        {text.data
          .trimEnd()
          .split("\n")
          .map((line, i) => (
            <p key={i} dir="auto" className="min-h-[1lh] break-words">
              {line}
            </p>
          ))}
      </div>
      <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
        <span>
          Tesseract{languages ? `, ${languages.join("+")}` : ""}. Check against
          the image.
        </span>
        <Button
          variant="ghost"
          size="icon-xs"
          aria-label="Copy text"
          onClick={() => copy(text.data.trimEnd())}
        >
          <CopyIcon />
        </Button>
      </div>
    </div>
  )
}
