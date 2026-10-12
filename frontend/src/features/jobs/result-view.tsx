import type { ResultOut } from "@/api/gen/types.gen"
import { shortHash } from "@/lib/format"

// MV-007 / MV-016 / AI-001: metadata, OCR and extraction results get a readable view; other kinds
// show their JSON.
export function ResultView({ result }: { result: ResultOut }) {
  if (result.kind === "ExtractionResult")
    return <ExtractionView data={result.payload as unknown as Extraction} />
  if (result.kind === "MediaMetadata")
    return <MetadataView data={result.payload as unknown as MediaMetadata} />
  if (result.kind === "OcrText")
    return <OcrView data={result.payload as unknown as OcrText} />
  return <>{JSON.stringify(result.payload)}</>
}

type Timestamp = {
  tag: string
  role: "created" | "modified" | "gps"
  raw: string
  iso: string | null
  zone: "explicit" | "assumed_utc" | "unknown"
}

type MediaMetadata = {
  media_sha256: string
  kind: "image" | "video"
  mime: string
  gps: {
    latitude: number
    longitude: number
    altitude_m: number | null
    source: string
  } | null
  device: {
    make: string | null
    model: string | null
    lens: string | null
    serial: string | null
  } | null
  software: string[]
  created: Timestamp | null
  modified: Timestamp | null
  timestamps: Timestamp[]
  width: number | null
  height: number | null
  duration_s: number | null
  codecs: string[]
  warnings: string[]
  tags: Record<string, unknown>
}

type OcrText = {
  image_sha256: string
  text: string
  languages: string[]
  lines: { text: string; confidence: number; box: number[] }[]
  mean_confidence: number | null
}

const ZONE: Record<Timestamp["zone"], string> = {
  explicit: "zone from the file",
  assumed_utc: "UTC per the format",
  unknown: "no time zone in the file",
}

function Row({
  label,
  children,
}: {
  label: string
  children: React.ReactNode
}) {
  return (
    <div className="grid grid-cols-[7rem_1fr] gap-2">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="break-all">{children}</dd>
    </div>
  )
}

function When({ t }: { t: Timestamp }) {
  return (
    <>
      {t.iso ?? t.raw}{" "}
      <span className="text-muted-foreground">
        ({ZONE[t.zone]}; {t.tag})
      </span>
    </>
  )
}

function MetadataView({ data }: { data: MediaMetadata }) {
  const device = data.device
    ? [data.device.make, data.device.model].filter(Boolean).join(" ")
    : ""
  const size = data.width && data.height ? `${data.width}×${data.height}` : null
  return (
    <div className="flex flex-col gap-2 font-sans break-normal">
      <div className="font-medium">
        Metadata of {data.kind} {shortHash(data.media_sha256)}
        {size ? ` · ${size}` : ""}
        {data.duration_s ? ` · ${data.duration_s.toFixed(1)} s` : ""}
        {data.codecs.length ? ` · ${data.codecs.join(", ")}` : ""}
      </div>
      <dl className="flex flex-col gap-1">
        <Row label="GPS">
          {data.gps ? (
            <strong className="text-media">
              {data.gps.latitude.toFixed(6)}, {data.gps.longitude.toFixed(6)}
              {data.gps.altitude_m != null ? ` · ${data.gps.altitude_m} m` : ""}
            </strong>
          ) : (
            <span className="text-muted-foreground">none</span>
          )}
        </Row>
        <Row label="Device">
          {device || data.device?.lens || data.device?.serial ? (
            <strong>
              {device}
              {data.device?.lens ? ` · lens ${data.device.lens}` : ""}
              {data.device?.serial ? ` · serial ${data.device.serial}` : ""}
            </strong>
          ) : (
            <span className="text-muted-foreground">none</span>
          )}
        </Row>
        <Row label="Software">
          {data.software.length ? (
            <strong>{data.software.join(" · ")}</strong>
          ) : (
            <span className="text-muted-foreground">none</span>
          )}
        </Row>
        <Row label="Created">
          {data.created ? (
            <When t={data.created} />
          ) : (
            <span className="text-muted-foreground">unknown</span>
          )}
        </Row>
        <Row label="Modified">
          {data.modified ? (
            <When t={data.modified} />
          ) : (
            <span className="text-muted-foreground">unknown</span>
          )}
        </Row>
      </dl>
      {data.warnings.map((w) => (
        <p
          key={w}
          className="rounded-md bg-warning-muted px-2 py-1 text-warning"
        >
          {w}
        </p>
      ))}
      <details>
        <summary className="cursor-pointer text-muted-foreground">
          All {Object.keys(data.tags).length} tags and {data.timestamps.length}{" "}
          timestamps
        </summary>
        <dl className="mt-1 flex flex-col gap-0.5 font-mono">
          {data.timestamps.map((t) => (
            <Row key={`ts-${t.tag}`} label={t.role}>
              <When t={t} />
            </Row>
          ))}
          {Object.entries(data.tags).map(([k, v]) => (
            <div
              key={k}
              className="grid grid-cols-[minmax(10rem,1fr)_2fr] gap-2"
            >
              <dt className="text-muted-foreground">{k}</dt>
              <dd className="break-all">
                {typeof v === "string" ? v : JSON.stringify(v)}
              </dd>
            </div>
          ))}
        </dl>
      </details>
    </div>
  )
}

function OcrView({ data }: { data: OcrText }) {
  return (
    <div className="flex flex-col gap-1 font-sans">
      <div className="font-medium">
        Text in image {shortHash(data.image_sha256)} ({data.languages.join("+")}
        {data.mean_confidence != null
          ? `, mean confidence ${data.mean_confidence}`
          : ""}
        )
      </div>
      {data.lines.length ? (
        <ol className="flex flex-col gap-0.5">
          {data.lines.map((line, i) => (
            <li key={i} className="flex gap-2">
              <span dir="auto" className="flex-1">
                {line.text}
              </span>
              <span className="text-muted-foreground">
                {Math.round(line.confidence)}%
              </span>
            </li>
          ))}
        </ol>
      ) : (
        <p className="text-muted-foreground">No text found.</p>
      )}
    </div>
  )
}

type Extraction = {
  evidence_sha256: string
  model: string | null
  prompt: string | null
  chunks: number
  chars: number
  truncated: boolean
  entities: { entity_id: string; entity_schema: string; caption_hint: string }[]
  dropped: string[]
}

function ExtractionView({ data }: { data: Extraction }) {
  const n = data.entities.length
  return (
    <div className="flex flex-col gap-2 font-sans break-normal">
      <p>
        {n} {n === 1 ? "entity" : "entities"} proposed from{" "}
        <span className="font-mono">{shortHash(data.evidence_sha256)}</span>.
        Review them under Proposals.
      </p>
      {n ? (
        <ul className="flex flex-wrap gap-1.5">
          {data.entities.map((e) => (
            <li
              key={e.entity_id}
              className="rounded-md bg-ai-muted px-1.5 py-0.5 text-[13px] text-ai"
            >
              {e.caption_hint}{" "}
              <span className="opacity-75">{e.entity_schema}</span>
            </li>
          ))}
        </ul>
      ) : null}
      <p className="text-[13px] text-muted-foreground">
        {data.model ? `${data.model} · ${data.prompt} · ` : ""}
        {data.chars.toLocaleString()} characters in {data.chunks}{" "}
        {data.chunks === 1 ? "part" : "parts"}
        {data.truncated ? " (the rest of the text was not read)" : ""}
      </p>
      {data.dropped.length ? (
        <details className="text-[13px] text-muted-foreground">
          <summary>{data.dropped.length} left out</summary>
          <ul className="mt-1 list-disc pl-5">
            {data.dropped.map((d, i) => (
              <li key={i}>{d}</li>
            ))}
          </ul>
        </details>
      ) : null}
    </div>
  )
}
