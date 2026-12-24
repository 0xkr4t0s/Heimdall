import { MATCH_LABEL, timecode } from "@/features/search/model"
import { formatBytes, shortHash } from "@/lib/format"
import {
  EvidenceLink,
  Muted,
  Outside,
  Picture,
  Row,
  Rows,
  type View,
  When,
  card,
  count,
  join,
  percent,
  table,
  words,
} from "./parts"

export type Timestamp = {
  tag: string
  role: "created" | "modified" | "gps"
  raw: string
  iso: string | null
  zone: "explicit" | "assumed_utc" | "unknown"
}

export type MediaMetadata = {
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

export type OcrText = {
  image_sha256: string
  text: string
  languages: string[]
  lines: { text: string; confidence: number; box: number[] }[]
  mean_confidence: number | null
}

export type ForensicCheck = {
  check: string
  title: string
  image_sha256: string
  overlay_sha256: string | null
  width: number
  height: number
  summary: string
  reading: string
  advisory: boolean
  regions: {
    label: string
    x: number
    y: number
    width: number
    height: number
  }[]
  measurements: Record<string, unknown>
}

const ZONE: Record<Timestamp["zone"], string> = {
  explicit: "zone from the file",
  assumed_utc: "UTC per the format",
  unknown: "no time zone in the file",
}

function Stamp({ t }: { t: Timestamp }) {
  return (
    <>
      {t.iso ?? t.raw}{" "}
      <span className="text-muted-foreground">
        ({ZONE[t.zone]}; {t.tag})
      </span>
    </>
  )
}

export function MetadataView({ data }: { data: MediaMetadata }) {
  const device = data.device
    ? [data.device.make, data.device.model].filter(Boolean).join(" ")
    : ""
  const size = data.width && data.height ? `${data.width}×${data.height}` : null
  return (
    <div className="flex flex-col gap-2">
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
            <Stamp t={data.created} />
          ) : (
            <span className="text-muted-foreground">unknown</span>
          )}
        </Row>
        <Row label="Modified">
          {data.modified ? (
            <Stamp t={data.modified} />
          ) : (
            <span className="text-muted-foreground">unknown</span>
          )}
        </Row>
      </dl>
      {data.warnings.map((w) => (
        <p key={w} className="rounded-md bg-secondary px-2 py-1 font-medium">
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
              <Stamp t={t} />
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

export function ForensicView({
  data,
  caseId,
}: {
  data: ForensicCheck
  caseId: string
}) {
  const overlayUrl = data.overlay_sha256
    ? `/api/evidence/${data.overlay_sha256}/content?case_id=${encodeURIComponent(caseId)}`
    : null
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">
        {data.title} of image {shortHash(data.image_sha256)}
        {data.advisory ? (
          <span className="font-normal text-muted-foreground">
            {" "}
            · advisory only, not proof of an edit
          </span>
        ) : null}
      </div>
      <p>{data.summary}</p>
      {overlayUrl ? (
        <a
          href={overlayUrl}
          target="_blank"
          rel="noreferrer noopener"
          title="Open the overlay at full size"
        >
          <img
            src={overlayUrl}
            alt={`${data.title} overlay`}
            loading="lazy"
            className="max-h-72 w-full rounded-lg bg-media object-contain"
          />
        </a>
      ) : null}
      {data.regions.length ? (
        <ul className="flex flex-wrap gap-1.5">
          {data.regions.map((r) => (
            <li key={r.label} className="rounded-md border px-1.5 py-0.5">
              <strong>{r.label}</strong> {r.width}×{r.height} px at {r.x}, {r.y}
            </li>
          ))}
        </ul>
      ) : null}
      {overlayUrl ? (
        <p className="text-muted-foreground">{data.reading}</p>
      ) : null}
      <details>
        <summary className="cursor-pointer text-muted-foreground">
          Measurements
        </summary>
        <pre className="mt-1 font-mono break-all whitespace-pre-wrap">
          {JSON.stringify(data.measurements, null, 2)}
        </pre>
      </details>
    </div>
  )
}

export type CredentialsManifest = {
  label: string
  title: string | null
  generator: string | null
  signer: {
    name: string | null
    organization: string | null
    serial: string | null
    algorithm: string | null
    time: string | null
    time_trusted: boolean | null
    revoked: boolean | null
  } | null
  actions: {
    action: string
    when: string | null
    software: string | null
    source_type: string | null
    description: string | null
  }[]
  ingredients: {
    title: string | null
    format: string | null
    relationship: string | null
    manifest: string | null
    problems: { code: string; explanation: string | null }[]
  }[]
}

export type ContentCredentials = {
  media_sha256: string
  kind: "image" | "video"
  status: "none" | "remote" | "unreadable" | "invalid" | "valid" | "trusted"
  meaning: string
  remote_url: string | null
  manifests: CredentialsManifest[]
  problems: { code: string; explanation: string | null }[]
  ai_claimed: boolean
  tool: string
  evidence: string | null
}

const CREDENTIALS_STATUS: Record<ContentCredentials["status"], string> = {
  none: "none found",
  remote: "kept elsewhere, not checked",
  unreadable: "could not be read",
  invalid: "checks failed",
  valid: "intact, signer not on the trust list",
  trusted: "intact, signer on the trust list",
}

// Everything a manifest says is the signer's claim, so the view words it as one. The remote address
// is only named, never a link: opening it would tell its host about the case (06 §5).
export function CredentialsView({ data }: { data: ContentCredentials }) {
  const [own, ...earlier] = data.manifests
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">
        Content Credentials of {data.kind} {shortHash(data.media_sha256)}:{" "}
        {CREDENTIALS_STATUS[data.status]}
      </div>
      <p
        className={
          data.status === "invalid"
            ? "rounded-md bg-destructive-muted px-2 py-1 text-destructive"
            : "text-muted-foreground"
        }
      >
        {data.meaning}
      </p>
      {data.remote_url ? (
        <dl>
          <Row label="Kept at">{data.remote_url}</Row>
        </dl>
      ) : null}
      {data.ai_claimed ? (
        <p className="rounded-md bg-ai-muted px-2 py-1 text-ai">
          The manifest says AI made some or all of this {data.kind}.
        </p>
      ) : null}
      {own ? <ManifestDetails manifest={own} /> : null}
      {earlier.map((m) => (
        <details key={m.label}>
          <summary className="cursor-pointer text-muted-foreground">
            Made from {m.title ?? "a file"} with its own credentials
          </summary>
          <div className="mt-1">
            <ManifestDetails manifest={m} />
          </div>
        </details>
      ))}
      {data.problems.length ? (
        <dl className="flex flex-col gap-0.5">
          {data.problems.map((p, i) => (
            <Row key={i} label="Failed check">
              {p.explanation ?? p.code}{" "}
              <span className="text-muted-foreground">({p.code})</span>
            </Row>
          ))}
        </dl>
      ) : null}
      <p className="text-sm text-muted-foreground">
        {data.tool}
        {data.evidence
          ? ` · full report in evidence ${shortHash(data.evidence)}`
          : ""}
      </p>
    </div>
  )
}

function ManifestDetails({ manifest }: { manifest: CredentialsManifest }) {
  const { signer } = manifest
  return (
    <dl className="flex flex-col gap-1">
      <Row label="Signed by">
        {signer?.name || signer?.organization ? (
          <strong>
            {[signer.name, signer.organization].filter(Boolean).join(", ")}
          </strong>
        ) : (
          <span className="text-muted-foreground">not named</span>
        )}
        {signer?.revoked ? " (certificate revoked)" : ""}
      </Row>
      <Row label="Signed at">
        {signer?.time ? (
          <>
            {signer.time}
            {signer.time_trusted === false ? (
              <span className="text-muted-foreground">
                {" "}
                (time stamp authority not on the trust list)
              </span>
            ) : null}
          </>
        ) : (
          <span className="text-muted-foreground">no time stamp</span>
        )}
      </Row>
      {manifest.generator ? (
        <Row label="Written by">{manifest.generator}</Row>
      ) : null}
      {manifest.actions.map((a, i) => (
        <Row key={i} label={i === 0 ? "Claims" : ""}>
          {a.action.replace(/^c2pa\./, "").replaceAll("_", " ")}
          {[a.source_type, a.software, a.when, a.description]
            .filter(Boolean)
            .map((part) => ` · ${part}`)
            .join("")}
        </Row>
      ))}
      {manifest.ingredients.map((g, i) => (
        <Row key={i} label={i === 0 ? "Made from" : ""}>
          {g.title ?? "an unnamed file"}
          {g.manifest ? "" : " (without its own credentials)"}
          {g.problems.length ? (
            <span className="text-destructive">
              {" "}
              (failed when added:{" "}
              {g.problems.map((p) => p.explanation ?? p.code).join("; ")})
            </span>
          ) : null}
        </Row>
      ))}
    </dl>
  )
}

export function OcrView({ data }: { data: OcrText }) {
  return (
    <div className="flex flex-col gap-1">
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

type MediaItem = {
  media_sha256: string
  mime: string
  size: number
  kind: "video" | "image" | "audio"
  source_url: string | null
  webpage_url: string | null
  metadata_sha256: string | null
  platform: string | null
  platform_id: string | null
  title: string | null
  description: string | null
  uploader: string | null
  uploader_id: string | null
  channel: string | null
  upload_date: string | null
  timestamp: string | null
  duration_s: number | null
  width: number | null
  height: number | null
  view_count: number | null
  like_count: number | null
  comment_count: number | null
  repost_count: number | null
  tags: string[]
  tool: string | null
}

const FILE: Record<MediaItem["kind"], string> = {
  video: "Video",
  image: "Picture",
  audio: "Recording",
}

function MediaItemView({ data, caseId }: { data: MediaItem; caseId: string }) {
  const numbers = join([
    data.view_count != null && count(data.view_count, "view"),
    data.like_count != null && count(data.like_count, "like"),
    data.comment_count != null && count(data.comment_count, "comment"),
    data.repost_count != null && count(data.repost_count, "repost"),
  ])
  const posted = data.timestamp ?? data.upload_date
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium wrap-anywhere">
        {data.title || `${FILE[data.kind] ?? "File"} without a title`}
      </div>
      {data.kind === "image" ? (
        <Picture
          sha256={data.media_sha256}
          caseId={caseId}
          alt={data.title || "The picture"}
          large
        />
      ) : null}
      <Rows
        rows={[
          [
            FILE[data.kind] ?? "File",
            <>
              <EvidenceLink sha256={data.media_sha256} caseId={caseId} />{" "}
              <span className="text-muted-foreground">
                {join([
                  data.mime,
                  formatBytes(data.size),
                  data.width && data.height && `${data.width}×${data.height}`,
                  data.duration_s != null && `${data.duration_s.toFixed(1)} s`,
                ])}
              </span>
            </>,
          ],
          [
            "Page",
            data.webpage_url && (
              <Outside href={data.webpage_url}>{data.webpage_url}</Outside>
            ),
          ],
          [
            "Taken from",
            data.source_url !== data.webpage_url && data.source_url,
          ],
          [
            "Posted by",
            join([
              data.uploader ?? data.channel,
              data.uploader_id !== data.uploader && data.uploader_id,
              data.platform !== "direct" && data.platform,
            ]),
          ],
          ["Posted", posted && <When at={posted} />],
          ["Text", data.description !== data.title && data.description],
          ["Numbers", numbers],
          ["Tags", data.tags.join(", ")],
          [
            "Page's data",
            data.metadata_sha256 && (
              <EvidenceLink sha256={data.metadata_sha256} caseId={caseId} />
            ),
          ],
          ["Fetched with", data.tool],
        ]}
      />
    </div>
  )
}

type Crop = {
  sha256: string
  source_sha256: string
  x: number
  y: number
  width: number
  height: number
}

type Keyframe = {
  sha256: string
  video_sha256: string
  timestamp_s: number
  reason: "first" | "scene" | "interval"
  width: number
  height: number
}

const KEPT: Record<Keyframe["reason"], string> = {
  first: "First frame",
  scene: "New scene",
  interval: "Regular interval",
}

type Thumbnail = {
  url: string
  sha256: string
  phash: string | null
  width: number
  height: number
}

type Transcript = {
  media_sha256: string
  transcript_sha256: string | null
  task: "transcribe" | "translate"
  language: string | null
  language_probability: number | null
  duration_s: number | null
  model: string
  segments: {
    start_s: number
    end_s: number
    text: string
    avg_logprob: number
  }[]
}

// Below this mean log-probability Whisper is often wrong (the adapter's own note).
const UNSURE = -1

function languageName(code: string) {
  try {
    return new Intl.DisplayNames("en", { type: "language" }).of(code) ?? code
  } catch {
    return code
  }
}

function TranscriptView({
  data,
  caseId,
}: {
  data: Transcript
  caseId: string
}) {
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">
        {data.task === "translate" ? "Speech, put into English" : "Speech"}
        {data.language ? `, spoken in ${languageName(data.language)}` : ""}
        {data.language_probability != null ? (
          <span className="font-normal text-muted-foreground">
            {" "}
            ({percent(data.language_probability)} sure of the language)
          </span>
        ) : null}
      </div>
      {data.segments.length ? (
        <ol className="flex flex-col gap-0.5">
          {data.segments.map((s, i) => (
            <li key={i} className="flex gap-3">
              <span className="w-12 shrink-0 text-right text-muted-foreground tabular-nums">
                {timecode(s.start_s)}
              </span>
              <span>
                <span dir="auto">{s.text.trim()}</span>
                {s.avg_logprob < UNSURE ? (
                  <span className="text-muted-foreground"> (unsure)</span>
                ) : null}
              </span>
            </li>
          ))}
        </ol>
      ) : (
        <Muted>No speech found.</Muted>
      )}
      <Rows
        rows={[
          [
            "Heard in",
            <EvidenceLink sha256={data.media_sha256} caseId={caseId} />,
          ],
          [
            "Transcript",
            data.transcript_sha256 && (
              <EvidenceLink sha256={data.transcript_sha256} caseId={caseId} />
            ),
          ],
          ["Model", `Whisper ${data.model}`],
        ]}
      />
    </div>
  )
}

type FrameSheet = {
  sheet_sha256: string
  media_sha256: string
  start_s: number
  end_s: number
  times_s: number[]
  columns: number
  rows: number
  width: number
  height: number
}

type SoundPicture = {
  picture_sha256: string
  media_sha256: string
  start_s: number
  end_s: number
  max_hz: number
  loudest: { time_s: number; dbfs: number }[]
  silent_share: number
  width: number
  height: number
}

const stretch = (of: { start_s: number; end_s: number }) =>
  `${timecode(of.start_s)} to ${timecode(of.end_s)}`

function FrameSheetView({
  data,
  caseId,
}: {
  data: FrameSheet
  caseId: string
}) {
  const one = data.times_s.length === 1
  const title = one
    ? `Frame at ${timecode(data.times_s[0])}`
    : `${data.times_s.length} frames, ${stretch(data)}`
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">{title}</div>
      <Picture sha256={data.sheet_sha256} caseId={caseId} alt={title} large />
      <Rows
        rows={[
          [
            "Taken from",
            <EvidenceLink sha256={data.media_sha256} caseId={caseId} />,
          ],
          [
            one ? "Frame" : "Sheet",
            <EvidenceLink sha256={data.sheet_sha256} caseId={caseId} />,
          ],
        ]}
      />
    </div>
  )
}

function SoundPictureView({
  data,
  caseId,
}: {
  data: SoundPicture
  caseId: string
}) {
  const title = `Sound, ${stretch(data)}`
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">{title}</div>
      <Picture sha256={data.picture_sha256} caseId={caseId} alt={title} large />
      <p className="text-muted-foreground">
        Time runs from left to right and low to high tones from bottom to top.
        Brighter is louder.
      </p>
      <Rows
        rows={[
          [
            "Loudest at",
            data.loudest.map((l) => timecode(l.time_s)).join(", "),
          ],
          ["Silent", percent(data.silent_share)],
          [
            "Heard in",
            <EvidenceLink sha256={data.media_sha256} caseId={caseId} />,
          ],
          [
            "Picture",
            <EvidenceLink sha256={data.picture_sha256} caseId={caseId} />,
          ],
        ]}
      />
    </div>
  )
}

type SoundClip = {
  clip_sha256: string
  media_sha256: string
  start_s: number
  end_s: number
}

function SoundClipView({ data, caseId }: { data: SoundClip; caseId: string }) {
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">Recording, {stretch(data)}</div>
      <Rows
        rows={[
          [
            "Taken from",
            <EvidenceLink sha256={data.media_sha256} caseId={caseId} />,
          ],
          [
            "Recording",
            <EvidenceLink sha256={data.clip_sha256} caseId={caseId} />,
          ],
        ]}
      />
    </div>
  )
}

type RevImgHit = {
  engine: string
  rank: number
  page_url: string
  page_title: string | null
  site_name: string | null
  image_url: string | null
  match_type: string
  first_seen: string | null
  width: number | null
  height: number | null
  frame_sha256: string
}

const size = (of: { width: number; height: number }) =>
  `${of.width}×${of.height} px`

export const mediaViews: Record<string, View> = {
  MediaMetadata: card<MediaMetadata>((data) => <MetadataView data={data} />),
  ForensicCheck: card<ForensicCheck>((data, caseId) => (
    <ForensicView data={data} caseId={caseId} />
  )),
  ContentCredentials: card<ContentCredentials>((data) => (
    <CredentialsView data={data} />
  )),
  OcrText: card<OcrText>((data) => <OcrView data={data} />),
  Transcript: card<Transcript>((data, caseId) => (
    <TranscriptView data={data} caseId={caseId} />
  )),
  FrameSheet: card<FrameSheet>((data, caseId) => (
    <FrameSheetView data={data} caseId={caseId} />
  )),
  SoundPicture: card<SoundPicture>((data, caseId) => (
    <SoundPictureView data={data} caseId={caseId} />
  )),
  SoundClip: card<SoundClip>((data, caseId) => (
    <SoundClipView data={data} caseId={caseId} />
  )),
  MediaItem: card<MediaItem>((data, caseId) => (
    <MediaItemView data={data} caseId={caseId} />
  )),
  Crop: table<Crop>("crop", "crops", [
    {
      head: "Crop",
      cell: (c, caseId) => (
        <Picture sha256={c.sha256} caseId={caseId} alt="The crop" />
      ),
    },
    { head: "Size", cell: size },
    { head: "Left, top", cell: (c) => `${c.x}, ${c.y}` },
    {
      head: "Cut from",
      cell: (c, caseId) => (
        <EvidenceLink sha256={c.source_sha256} caseId={caseId} />
      ),
    },
    {
      head: "Evidence",
      cell: (c, caseId) => <EvidenceLink sha256={c.sha256} caseId={caseId} />,
    },
  ]),
  Keyframe: table<Keyframe>("frame", "frames", [
    {
      head: "Frame",
      cell: (f, caseId) => (
        <Picture
          sha256={f.sha256}
          caseId={caseId}
          alt={`Frame at ${timecode(f.timestamp_s)}`}
        />
      ),
    },
    { head: "Time in video", cell: (f) => timecode(f.timestamp_s) },
    { head: "Kept as", cell: (f) => KEPT[f.reason] ?? f.reason },
    { head: "Size", cell: size },
    {
      head: "Evidence",
      cell: (f, caseId) => <EvidenceLink sha256={f.sha256} caseId={caseId} />,
    },
  ]),
  Thumbnail: table<Thumbnail>("small picture saved", "small pictures saved", [
    {
      head: "Picture",
      cell: (t, caseId) => (
        <Picture sha256={t.sha256} caseId={caseId} alt="The saved picture" />
      ),
    },
    { head: "Size", cell: size },
    { head: "Address", cell: (t) => t.url },
    {
      head: "Evidence",
      cell: (t, caseId) => <EvidenceLink sha256={t.sha256} caseId={caseId} />,
    },
  ]),
  RevImgHit: table<RevImgHit>(
    "page with the picture",
    "pages with the picture",
    [
      { head: "Rank", cell: (h) => h.rank },
      {
        head: "Page",
        cell: (h) => (
          <>
            <Outside href={h.page_url}>{h.page_title || h.page_url}</Outside>
            <Muted>{h.site_name ?? h.page_url}</Muted>
          </>
        ),
      },
      {
        head: "Match",
        cell: (h) =>
          MATCH_LABEL[h.match_type as keyof typeof MATCH_LABEL] ?? h.match_type,
      },
      {
        head: "Size",
        cell: (h) => h.width && h.height && `${h.width}×${h.height} px`,
      },
      {
        head: "First seen",
        cell: (h) => h.first_seen && <When at={h.first_seen} />,
      },
      { head: "Engine", cell: (h) => words(h.engine) },
      {
        head: "Searched for",
        cell: (h, caseId) => (
          <EvidenceLink sha256={h.frame_sha256} caseId={caseId} />
        ),
      },
    ]
  ),
}
