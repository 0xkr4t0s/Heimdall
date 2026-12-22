import type { ResultOut } from "@/api/gen/types.gen"
import type { ConflictReport } from "@/features/map/case-map"
import { shortHash } from "@/lib/format"
import {
  type CompanyCandidate,
  CompanyCandidateView,
  type CompanyLookup,
  CompanyLookupView,
  type CompanyRecord,
  CompanyRecordView,
} from "./company-view"

// CORE-015 / MV-007 / MV-010 / MV-011 / MV-016 / MV-017 / AI-001 / INV-001 / INV-003 / INV-004 /
// INV-005 / INV-009 / TI-001 / TI-002 / TI-003 / TI-005 / GEO-006: results with a readable view of
// their own; other kinds show their JSON.
export function ResultView({
  result,
  caseId,
}: {
  result: ResultOut
  caseId: string
}) {
  if (result.kind === "ForensicCheck")
    return (
      <ForensicView
        data={result.payload as unknown as ForensicCheck}
        caseId={caseId}
      />
    )
  if (result.kind === "AccountHit")
    return <AccountView data={result.payload as unknown as AccountHit} />
  if (result.kind === "ChannelPost")
    return (
      <PostView
        data={result.payload as unknown as ChannelPost}
        caseId={caseId}
      />
    )
  if (result.kind === "AccountAvatar")
    return (
      <AvatarView
        data={result.payload as unknown as AccountAvatar}
        caseId={caseId}
      />
    )
  if (result.kind === "CompanyLookup")
    return (
      <CompanyLookupView data={result.payload as unknown as CompanyLookup} />
    )
  if (result.kind === "CompanyRecord")
    return (
      <CompanyRecordView data={result.payload as unknown as CompanyRecord} />
    )
  if (result.kind === "CompanyCandidate")
    return (
      <CompanyCandidateView
        data={result.payload as unknown as CompanyCandidate}
      />
    )
  if (result.kind === "ConflictEvent")
    return <ConflictView data={result.payload as unknown as ConflictReport} />
  if (result.kind === "BreachHit")
    return <BreachView data={result.payload as unknown as BreachHit} />
  if (result.kind === "ContentCredentials")
    return (
      <CredentialsView data={result.payload as unknown as ContentCredentials} />
    )
  if (result.kind === "EmailAccount")
    return <EmailAccountView data={result.payload as unknown as EmailAccount} />
  if (result.kind === "ExtractionResult")
    return <ExtractionView data={result.payload as unknown as Extraction} />
  if (result.kind === "FactCheckHit")
    return <FactCheckView data={result.payload as unknown as FactCheckHit} />
  if (result.kind === "FollowedChannel")
    return <ChannelView data={result.payload as unknown as FollowedChannel} />
  if (result.kind === "HostReport")
    return <HostView data={result.payload as unknown as HostReport} />
  if (result.kind === "MediaMetadata")
    return <MetadataView data={result.payload as unknown as MediaMetadata} />
  if (result.kind === "OcrText")
    return <OcrView data={result.payload as unknown as OcrText} />
  if (result.kind === "PassiveDnsHit")
    return <PassiveDnsView data={result.payload as unknown as PassiveDnsHit} />
  if (result.kind === "PhoneNumber")
    return <PhoneView data={result.payload as unknown as PhoneNumber} />
  if (result.kind === "WebsiteScan")
    return <WebsiteScanView data={result.payload as unknown as WebsiteScan} />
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

type AccountAvatar = {
  account: string
  platform: string
  username: string
  url: string
  sha256: string
  phash: string | null
  width: number
  height: number
  compared: boolean
  note: string | null
}

type AccountHit = {
  platform: string
  username: string
  id_type: string
  profile_url: string
  found_by: string[]
  searched: string
  depth: number
  tags: string[]
  fields: Record<string, string>
  name: string | null
  bio: string | null
  location: string | null
  avatar_url: string | null
  created_at: string | null
  links: string[]
  discovered: Record<string, string>
}

type EmailAccount = {
  platform: string
  found_by: "gravatar" | "holehe"
  email: string
  username: string | null
  profile_url: string | null
  method: string | null
  control: "not_registered" | "unanswered" | null
  recovery_email: string | null
  recovery_phone: string | null
  name: string | null
  bio: string | null
  location: string | null
  job_title: string | null
  company: string | null
  avatar_url: string | null
  created_at: string | null
  links: { service: string | null; url: string }[]
}

type FactCheckHit = {
  query: string
  url: string
  title: string | null
  publisher: string | null
  publisher_site: string | null
  rating: string | null
  claim: string | null
  claimant: string | null
  claim_date: string | null
  review_date: string | null
}

type PostMedia = {
  kind: "image" | "video" | "audio" | "file"
  url: string | null
  sha256: string | null
  left_out: string | null
}

type ChannelPost = {
  channel: string
  channel_title: string | null
  url: string | null
  posted_at: string | null
  author: string | null
  forwarded_from: string | null
  title: string
  text: string | null
  media: PostMedia[]
  new: boolean
}

type FollowedChannel = {
  title: string | null
  description: string | null
  url: string
  posts: number
  new_posts: number
  gap: boolean
}

type BreachHit = {
  email: string
  name: string
  title: string | null
  domain: string | null
  breach_date: string | null
  accounts: number | null
  data_classes: string[]
  description: string | null
  verified: boolean
  fabricated: boolean
  spam_list: boolean
  malware: boolean
  stealer_log: boolean
}

type PassiveDnsHit = {
  domain: string
  ip_address: string
  seen_at: string | null
  resolver: string | null
}

type HostReport = {
  ip: string
  asn: string | null
  network: string | null
  location: string | null
  operating_system: string | null
  names: string[]
  labels: string[]
  services: {
    port: number
    transport: string | null
    protocol: string | null
    software: string[]
    certificate_sha256: string | null
    scanned_at: string | null
  }[]
}

type PhoneNumber = {
  searched: string
  e164: string
  calling_code: number
  country: string | null
  country_name: string | null
  possible_countries: string[]
  line_type: string | null
  valid: boolean
  problem: string | null
  extension: string | null
  variants: { style: string; text: string }[]
  search_query: string
}

type WebsiteScan = {
  report_url: string
  scanned_at: string | null
  url: string
  final_url: string
  title: string | null
  status: number | null
  ip: string | null
  asn: string | null
  asn_org: string | null
  country: string | null
  server: string | null
  visibility: string | null
  source: string | null
  tags: string[]
}

type OcrText = {
  image_sha256: string
  text: string
  languages: string[]
  lines: { text: string; confidence: number; box: number[] }[]
  mean_confidence: number | null
}

type ForensicCheck = {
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

function ForensicView({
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
    <div className="flex flex-col gap-2 font-sans break-normal">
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

type CredentialsManifest = {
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

type ContentCredentials = {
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
function CredentialsView({ data }: { data: ContentCredentials }) {
  const [own, ...earlier] = data.manifests
  return (
    <div className="flex flex-col gap-2 font-sans break-normal">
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

const MEDIA_KIND: Record<PostMedia["kind"], string> = {
  image: "Photo",
  video: "Video",
  audio: "Recording",
  file: "File",
}

const LINK = "break-words text-accent-foreground hover:underline"

function Outside({ href, children }: { href: string; children: string }) {
  return (
    <a href={href} target="_blank" rel="noreferrer noopener" className={LINK}>
      {children}
    </a>
  )
}

// Only saved files are shown: the browser makes no request to the channel's site (06 §5).
function PostView({ data, caseId }: { data: ChannelPost; caseId: string }) {
  return (
    <div className="flex flex-col gap-1.5 font-sans break-normal">
      <div className="font-medium">
        {data.url ? (
          <Outside href={data.url}>{data.title}</Outside>
        ) : (
          data.title
        )}
      </div>
      <div className="text-muted-foreground">
        {[
          data.channel_title ?? data.channel,
          data.author,
          data.posted_at?.replace("T", " ").replace("Z", " UTC"),
          data.forwarded_from ? `forwarded from ${data.forwarded_from}` : null,
          data.new ? null : "saved by an earlier run",
        ]
          .filter(Boolean)
          .join(" · ")}
      </div>
      {data.text && data.text !== data.title ? (
        <p className="break-words whitespace-pre-line">{data.text}</p>
      ) : null}
      {data.media.length ? (
        <ul className="flex flex-wrap items-end gap-2">
          {data.media.map((m, i) => {
            const file = m.sha256
              ? `/api/evidence/${m.sha256}/content?case_id=${encodeURIComponent(caseId)}`
              : null
            return (
              <li key={m.sha256 ?? m.url ?? i}>
                {file ? (
                  <a
                    href={file}
                    target="_blank"
                    rel="noreferrer noopener"
                    className={LINK}
                  >
                    {m.kind === "image" ? (
                      <img
                        src={file}
                        alt={`Photo ${i + 1} of the post`}
                        loading="lazy"
                        className="h-32 rounded-lg bg-media object-contain"
                      />
                    ) : (
                      `Open the ${MEDIA_KIND[m.kind].toLowerCase()}`
                    )}
                  </a>
                ) : (
                  <span className="text-muted-foreground">
                    {MEDIA_KIND[m.kind]} not saved
                    {m.left_out ? `: ${m.left_out}` : ""}
                  </span>
                )}
              </li>
            )
          })}
        </ul>
      ) : null}
    </div>
  )
}

function ChannelView({ data }: { data: FollowedChannel }) {
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <div className="font-medium">
        <Outside href={data.url}>{data.title ?? data.url}</Outside>
      </div>
      {data.description ? (
        <p className="break-words whitespace-pre-line">{data.description}</p>
      ) : null}
      <div className="text-muted-foreground">
        {data.posts} {data.posts === 1 ? "post" : "posts"} read,{" "}
        {data.new_posts} new
      </div>
      {data.gap ? (
        <p>
          Older posts since the last check may be missing: this run didn’t reach
          back to it.
        </p>
      ) : null}
    </div>
  )
}

// The avatar is only named, never loaded: the browser makes no request to a third party (06 §5).
function FactCheckView({ data }: { data: FactCheckHit }) {
  const day = (date: string | null) => date?.slice(0, 10)
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <a
        href={data.url}
        target="_blank"
        rel="noreferrer noopener"
        className="font-medium break-words text-accent-foreground hover:underline"
      >
        {data.title ?? data.url}
      </a>
      <div className="text-muted-foreground">
        {[data.publisher ?? data.publisher_site, day(data.review_date)]
          .filter(Boolean)
          .join(" · ")}
      </div>
      <dl className="flex flex-col gap-1">
        <Row label="Rating">{data.rating ?? "none given"}</Row>
        {data.claim && <Row label="Claim checked">{data.claim}</Row>}
        {data.claimant && (
          <Row label="Claimed by">
            {[data.claimant, day(data.claim_date)].filter(Boolean).join(" · ")}
          </Row>
        )}
        <Row label="Searched for">{data.query}</Row>
      </dl>
    </div>
  )
}

// The case's own copy, from this origin.
function AvatarView({ data, caseId }: { data: AccountAvatar; caseId: string }) {
  return (
    <div className="flex items-center gap-3 font-sans break-normal">
      <img
        src={`/api/evidence/${data.sha256}/content?case_id=${encodeURIComponent(caseId)}`}
        alt={`Avatar of ${data.username} on ${data.platform}`}
        loading="lazy"
        className="size-12 shrink-0 rounded-md bg-media object-contain"
      />
      <div className="min-w-0">
        <div className="font-medium break-words">
          {data.platform} · {data.username}
        </div>
        <div className="text-muted-foreground">
          {data.width}×{data.height} px
          {data.compared
            ? " · compared with the case's other avatars"
            : ` · not compared: ${data.note ?? "no reason given"}`}
        </div>
      </div>
    </div>
  )
}

// The scanned site is shown as text, not as a link: opening it would show its owner a visit.
function WebsiteScanView({ data }: { data: WebsiteScan }) {
  const network = [data.asn, data.asn_org, data.country].filter(Boolean)
  const labels = [data.source, ...data.tags].filter(Boolean)
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <a
        href={data.report_url}
        target="_blank"
        rel="noreferrer noopener"
        title="Open the scan's report on urlscan.io"
        className="font-medium break-words text-accent-foreground hover:underline"
      >
        {data.title ?? data.final_url}
      </a>
      <div className="text-muted-foreground">
        {[
          data.scanned_at
            ? `scanned ${data.scanned_at.slice(0, 16).replace("T", " ")} UTC`
            : "scan time unknown",
          data.status != null ? `HTTP ${data.status}` : null,
          data.visibility !== "public" ? data.visibility : null,
        ]
          .filter(Boolean)
          .join(" · ")}
      </div>
      <dl className="flex flex-col gap-1">
        <Row label="Address">{data.url}</Row>
        {data.final_url !== data.url && (
          <Row label="Ended on">{data.final_url}</Row>
        )}
        {data.ip && (
          <Row label="Served from">{[data.ip, ...network].join(" · ")}</Row>
        )}
        {data.server && <Row label="Server">{data.server}</Row>}
        {labels.length > 0 && <Row label="Tags">{labels.join(" · ")}</Row>}
      </dl>
    </div>
  )
}

function ConflictView({ data }: { data: ConflictReport }) {
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <div className="font-medium break-words">
        {data.event_type}, {data.place}
      </div>
      <div className="text-muted-foreground">
        {data.date} · {data.lat.toFixed(4)}, {data.lon.toFixed(4)}
        {data.precision === "place"
          ? ""
          : ` (the middle of the ${data.precision})`}
      </div>
      <dl className="flex flex-col gap-1">
        {data.actors.length > 0 && (
          <Row label="Named">{data.actors.join(", ")}</Row>
        )}
        <Row label="Mentions">{data.mentions}</Row>
        {data.url && (
          <Row label="Article">
            <a
              href={data.url}
              target="_blank"
              rel="noreferrer noopener"
              className="text-accent-foreground hover:underline"
            >
              {data.url}
            </a>
          </Row>
        )}
      </dl>
    </div>
  )
}

function PassiveDnsView({ data }: { data: PassiveDnsHit }) {
  return (
    <div className="font-sans">
      <span className="font-medium break-all">{data.domain}</span> at{" "}
      <span className="font-medium break-all">{data.ip_address}</span>
      <div className="text-muted-foreground">
        {data.seen_at ? `Seen ${data.seen_at.slice(0, 10)}` : "No date given"}
        {data.resolver ? ` · ${data.resolver}` : ""}
      </div>
    </div>
  )
}

function HostView({ data }: { data: HostReport }) {
  const network = [data.network, data.asn].filter(Boolean).join(" · ")
  return (
    <div className="flex flex-col gap-2 font-sans break-normal">
      <div className="font-medium break-all">{data.ip}</div>
      <dl className="flex flex-col gap-1">
        {network && <Row label="Network">{network}</Row>}
        {data.location && <Row label="Location">{data.location}</Row>}
        {data.operating_system && (
          <Row label="System">{data.operating_system}</Row>
        )}
        {data.names.length > 0 && (
          <Row label="Names">{data.names.join(", ")}</Row>
        )}
        {data.labels.length > 0 && (
          <Row label="Labels">{data.labels.join(", ")}</Row>
        )}
        {data.services.map((s) => (
          <Row
            key={`${s.port}/${s.transport}`}
            label={`${s.port}/${s.transport ?? "?"}`}
          >
            {[s.protocol ?? "unknown service", ...s.software].join(" · ")}
            <span className="text-muted-foreground">
              {s.scanned_at ? ` · seen ${s.scanned_at.slice(0, 10)}` : ""}
              {s.certificate_sha256
                ? ` · certificate ${shortHash(s.certificate_sha256)}`
                : ""}
            </span>
          </Row>
        ))}
      </dl>
      {data.services.length === 0 && (
        <p className="text-muted-foreground">No open services seen.</p>
      )}
    </div>
  )
}

function AccountView({ data }: { data: AccountHit }) {
  const via =
    data.depth > 0 ? ` · found via ${data.searched} (hop ${data.depth})` : ""
  const discovered = Object.entries(data.discovered).filter(
    ([value]) => value.toLowerCase() !== data.username.toLowerCase()
  )
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <div className="flex flex-wrap items-baseline gap-x-2">
        <span className="font-medium">{data.platform}</span>
        <a
          href={data.profile_url}
          target="_blank"
          rel="noreferrer noopener"
          className="break-all text-accent-foreground hover:underline"
        >
          {data.profile_url}
        </a>
      </div>
      <div className="text-muted-foreground">
        {data.found_by.join(" + ")}
        {via}
        {data.tags.length ? ` · ${data.tags.join(", ")}` : ""}
      </div>
      {data.name || data.bio || data.location || data.created_at ? (
        <dl className="flex flex-col gap-1">
          {data.name && <Row label="Name">{data.name}</Row>}
          {data.bio && <Row label="Bio">{data.bio}</Row>}
          {data.location && <Row label="Location">{data.location}</Row>}
          {data.created_at && <Row label="Joined">{data.created_at}</Row>}
          {data.avatar_url && <Row label="Avatar">{data.avatar_url}</Row>}
          {data.links.length > 0 && (
            <Row label="Links">{data.links.join(" · ")}</Row>
          )}
          {discovered.length > 0 && (
            <Row label="Also named">
              {discovered
                .map(([value, type]) =>
                  type === "username" ? value : `${type} ${value}`
                )
                .join(" · ")}
            </Row>
          )}
        </dl>
      ) : null}
    </div>
  )
}

function BreachView({ data }: { data: BreachHit }) {
  const notes = [
    data.fabricated
      ? "Probably made up"
      : data.verified
        ? null
        : "Not verified",
    data.spam_list && "A spam list, not a breach of a service",
    data.stealer_log
      ? "Taken from people's machines by password-stealing malware"
      : data.malware && "Data from malware",
  ].filter(Boolean)
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <div className="font-medium">{data.title ?? data.name}</div>
      <div className="text-muted-foreground">
        {[
          data.domain,
          data.breach_date,
          data.accounts != null &&
            `${data.accounts.toLocaleString("en")} accounts`,
        ]
          .filter(Boolean)
          .join(" · ")}
      </div>
      {notes.map((note) => (
        <p key={String(note)} className="font-medium">
          {note}
        </p>
      ))}
      {data.description && <p>{data.description}</p>}
      <dl className="flex flex-col gap-1">
        <Row label="Address">{data.email}</Row>
        {data.data_classes.length > 0 && (
          <Row label="Data leaked">{data.data_classes.join(" · ")}</Row>
        )}
      </dl>
      <p className="text-sm text-muted-foreground">
        The breach as a whole held this data; which of it is about this address
        isn't known. Source: Have I Been Pwned.
      </p>
    </div>
  )
}

const LINE_TYPE: Record<string, string> = {
  fixed_line: "Fixed line",
  mobile: "Mobile",
  fixed_line_or_mobile:
    "Fixed line or mobile (the plan doesn't tell them apart)",
  toll_free: "Free to call",
  premium_rate: "Premium rate",
  shared_cost: "Shared cost",
  voip: "Internet telephony (VoIP)",
  personal_number: "Personal number (forwards to another line)",
  pager: "Pager",
  company_number: "Company-wide number",
  voicemail: "Voicemail",
}

function PhoneView({ data }: { data: PhoneNumber }) {
  const shared = data.possible_countries
  return (
    <div className="flex flex-col gap-2 font-sans break-normal">
      <div className="font-medium">{data.e164}</div>
      {data.valid ? null : (
        <p className="rounded-md bg-secondary px-2 py-1 font-medium">
          Not a valid number: {data.problem}
        </p>
      )}
      <dl className="flex flex-col gap-1">
        <Row label="Country">
          {data.country_name
            ? `${data.country_name} (${data.country})`
            : shared.length
              ? `Unclear. +${data.calling_code} is shared by ${shared.join(", ")}`
              : "None: an international service number"}
        </Row>
        <Row label="Line type">
          {data.line_type
            ? (LINE_TYPE[data.line_type] ?? data.line_type)
            : "Unknown"}
        </Row>
        {data.extension && <Row label="Extension">{data.extension}</Row>}
        {data.searched !== data.e164 && (
          <Row label="Looked up">{data.searched}</Row>
        )}
        <Row label="Web search">
          <span className="font-mono select-all">{data.search_query}</span>
        </Row>
      </dl>
      <details>
        <summary className="cursor-pointer text-muted-foreground">
          {data.variants.length} ways to write it
        </summary>
        <dl className="mt-1 flex flex-col gap-0.5">
          {data.variants.map((v) => (
            <div
              key={v.text}
              className="grid grid-cols-[minmax(10rem,1fr)_2fr] gap-2"
            >
              <dt className="text-muted-foreground">{v.style}</dt>
              <dd className="font-mono break-all select-all">{v.text}</dd>
            </div>
          ))}
        </dl>
      </details>
      <p className="text-muted-foreground">
        From the country&apos;s numbering plan. It doesn&apos;t show whether the
        number is in use, who has it, or whether it moved to another carrier.
      </p>
    </div>
  )
}

function EmailAccountView({ data }: { data: EmailAccount }) {
  const rows: [string, string | null][] = [
    ["Name", data.name],
    ["Bio", data.bio],
    ["Location", data.location],
    ["Work", [data.job_title, data.company].filter(Boolean).join(", ")],
    ["Joined", data.created_at],
    ["Avatar", data.avatar_url],
    [
      "Links",
      data.links
        .map((l) => (l.service ? `${l.service} ${l.url}` : l.url))
        .join(" · "),
    ],
    ["Recovery email", data.recovery_email],
    ["Recovery phone", data.recovery_phone],
  ]
  const known = rows.filter(([, value]) => value)
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <div className="flex flex-wrap items-baseline gap-x-2">
        <span className="font-medium">{data.platform}</span>
        {data.profile_url ? (
          <a
            href={data.profile_url}
            target="_blank"
            rel="noreferrer noopener"
            className="break-all text-accent-foreground hover:underline"
          >
            {data.profile_url}
          </a>
        ) : (
          <span className="break-all">{data.email}</span>
        )}
      </div>
      <div className="text-muted-foreground">
        {data.found_by}
        {data.method ? ` · asked by ${data.method}` : ""}
        {data.control === "unanswered"
          ? " · less certain: it gave no answer about a made-up address"
          : ""}
      </div>
      {known.length > 0 && (
        <dl className="flex flex-col gap-1">
          {known.map(([label, value]) => (
            <Row key={label} label={label}>
              {value}
            </Row>
          ))}
        </dl>
      )}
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
              className="rounded-md border border-dashed border-ai/60 px-1.5 py-0.5 text-sm text-ai"
            >
              {e.caption_hint}{" "}
              <span className="opacity-75">{e.entity_schema}</span>
            </li>
          ))}
        </ul>
      ) : null}
      <p className="text-sm text-muted-foreground">
        {data.model ? `${data.model} · ${data.prompt} · ` : ""}
        {data.chars.toLocaleString()} characters in {data.chunks}{" "}
        {data.chunks === 1 ? "part" : "parts"}
        {data.truncated ? " (the rest of the text was not read)" : ""}
      </p>
      {data.dropped.length ? (
        <details className="text-sm text-muted-foreground">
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
