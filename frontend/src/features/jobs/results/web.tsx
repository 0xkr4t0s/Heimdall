import {
  EvidenceLink,
  LINK,
  Muted,
  Outside,
  Picture,
  Row,
  Rows,
  type View,
  When,
  card,
  count,
  table,
  words,
} from "./parts"

export type FactCheckHit = {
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

export type PostMedia = {
  kind: "image" | "video" | "audio" | "file"
  url: string | null
  sha256: string | null
  left_out: string | null
}

export type ChannelPost = {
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

export type FollowedChannel = {
  title: string | null
  description: string | null
  url: string
  posts: number
  new_posts: number
  gap: boolean
}

export type WebsiteScan = {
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

const MEDIA_KIND: Record<PostMedia["kind"], string> = {
  image: "Photo",
  video: "Video",
  audio: "Recording",
  file: "File",
}

// Only saved files are shown: the browser makes no request to the channel's site (06 §5).
export function PostView({
  data,
  caseId,
}: {
  data: ChannelPost
  caseId: string
}) {
  return (
    <div className="flex flex-col gap-1.5">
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

export function ChannelView({ data }: { data: FollowedChannel }) {
  return (
    <div className="flex flex-col gap-1">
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

export function FactCheckView({ data }: { data: FactCheckHit }) {
  const day = (date: string | null) => date?.slice(0, 10)
  return (
    <div className="flex flex-col gap-1">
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

// The scanned site is shown as text, not as a link: opening it would show its owner a visit.
export function WebsiteScanView({ data }: { data: WebsiteScan }) {
  const network = [data.asn, data.asn_org, data.country].filter(Boolean)
  const labels = [data.source, ...data.tags].filter(Boolean)
  return (
    <div className="flex flex-col gap-1">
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

type WebSearchHit = {
  engine: string
  query: string
  rank: number
  url: string
  title: string | null
  snippet: string | null
  site_name: string | null
  evidence_sha256: string | null
}

type WebPageText = {
  rank: number
  url: string
  final_url: string | null
  title: string | null
  text_sha256: string | null
  chars: number
  truncated: boolean
  error: string | null
}

type OnionHit = {
  engine: string
  query: string
  rank: number
  url: string
  onion_address: string
  title: string | null
  description: string | null
  last_seen: string | null
  evidence_sha256: string | null
}

type PageCaptureResult = {
  requested_url: string
  final_url: string
  title: string | null
  status: number | null
  manifest_sha256: string
  files: Record<string, string>
  archive_format: string
}

type ArchiveSubmission = {
  service: string
  manifest_sha256: string
  submitted_at: string
  url: string | null
  archived_at: string | null
  error: string | null
}

// The captured site is shown as text, not as a link: opening it would show its owner a visit.
function CaptureView({
  data,
  caseId,
}: {
  data: PageCaptureResult
  caseId: string
}) {
  const shot = data.files["screenshot.png"]
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium wrap-anywhere">
        {data.title || data.final_url}
      </div>
      {shot ? (
        <Picture
          sha256={shot}
          caseId={caseId}
          alt={`Screenshot of ${data.title || data.final_url}`}
          large
        />
      ) : null}
      <dl className="flex flex-col gap-1">
        <Row label="Address">{data.final_url}</Row>
        {data.requested_url !== data.final_url && (
          <Row label="Asked for">{data.requested_url}</Row>
        )}
        {data.status != null && <Row label="Answer">HTTP {data.status}</Row>}
        <Row label="Files">
          <ul className="flex flex-wrap gap-x-3">
            {Object.entries(data.files).map(([name, sha256]) => (
              <li key={name}>
                <EvidenceLink sha256={sha256} caseId={caseId}>
                  {name}
                </EvidenceLink>
              </li>
            ))}
            <li>
              <EvidenceLink sha256={data.manifest_sha256} caseId={caseId}>
                manifest
              </EvidenceLink>
            </li>
          </ul>
        </Row>
      </dl>
    </div>
  )
}

const ARCHIVE: Record<string, string> = {
  internet_archive: "Internet Archive",
  archive_today: "archive.today",
}

function ArchiveView({
  data,
  caseId,
}: {
  data: ArchiveSubmission
  caseId: string
}) {
  const service = ARCHIVE[data.service] ?? data.service
  return (
    <div className="flex flex-col gap-1">
      <div className="font-medium">
        {data.url ? `Saved at ${service}` : `Not saved at ${service}`}
      </div>
      <Rows
        rows={[
          ["Copy", data.url && <Outside href={data.url}>{data.url}</Outside>],
          ["Copy from", data.archived_at && <When at={data.archived_at} />],
          ["Sent", <When at={data.submitted_at} />],
          ["Reason", data.error],
          [
            "Page capture",
            <EvidenceLink sha256={data.manifest_sha256} caseId={caseId} />,
          ],
        ]}
      />
    </div>
  )
}

const ENGINE: Record<string, string> = { duckduckgo: "DuckDuckGo" }

export const webViews: Record<string, View> = {
  ChannelPost: card<ChannelPost>((data, caseId) => (
    <PostView data={data} caseId={caseId} />
  )),
  FollowedChannel: card<FollowedChannel>((data) => <ChannelView data={data} />),
  FactCheckHit: card<FactCheckHit>((data) => <FactCheckView data={data} />),
  WebsiteScan: card<WebsiteScan>((data) => <WebsiteScanView data={data} />),
  WebSearchHit: table<WebSearchHit>("web page found", "web pages found", [
    { head: "Rank", cell: (h) => h.rank },
    {
      head: "Page",
      cell: (h) => (
        <>
          <Outside href={h.url}>{h.title || h.url}</Outside>
          {h.title ? <Muted>{h.site_name ?? h.url}</Muted> : null}
        </>
      ),
    },
    { head: "Extract", cell: (h) => h.snippet },
    { head: "Searched for", cell: (h) => h.query },
    { head: "Engine", cell: (h) => ENGINE[h.engine] ?? words(h.engine) },
    {
      head: "Evidence",
      cell: (h, caseId) =>
        h.evidence_sha256 && (
          <EvidenceLink sha256={h.evidence_sha256} caseId={caseId} />
        ),
    },
  ]),
  WebPageText: table<WebPageText>("page read", "pages read", [
    { head: "Rank", cell: (p) => p.rank },
    {
      head: "Page",
      cell: (p) => (
        <>
          <Outside href={p.final_url ?? p.url}>{p.title || p.url}</Outside>
          {p.title ? <Muted>{p.final_url ?? p.url}</Muted> : null}
        </>
      ),
    },
    {
      head: "Read",
      cell: (p) =>
        p.error ? (
          `Not read: ${p.error}`
        ) : (
          <>
            {count(p.chars, "character")}
            {p.truncated ? ", the rest was left out" : ""}
          </>
        ),
    },
    {
      head: "Text",
      cell: (p, caseId) =>
        p.text_sha256 && (
          <EvidenceLink sha256={p.text_sha256} caseId={caseId} />
        ),
    },
  ]),
  // An onion address is text to copy, not a link: it opens over Tor only, with Page capture.
  OnionHit: table<OnionHit>("onion page found", "onion pages found", [
    { head: "Rank", cell: (h) => h.rank },
    {
      head: "Page",
      cell: (h) => (
        <>
          <div className="font-medium">{h.title || "No title"}</div>
          <div className="font-mono text-xs text-muted-foreground select-all">
            {h.url}
          </div>
        </>
      ),
    },
    { head: "Extract", cell: (h) => h.description },
    {
      head: "Last seen",
      cell: (h) => h.last_seen && <When at={h.last_seen} />,
    },
    { head: "Searched for", cell: (h) => h.query },
    { head: "Engine", cell: (h) => ENGINE[h.engine] ?? words(h.engine) },
    {
      head: "Evidence",
      cell: (h, caseId) =>
        h.evidence_sha256 && (
          <EvidenceLink sha256={h.evidence_sha256} caseId={caseId} />
        ),
    },
  ]),
  PageCaptureResult: card<PageCaptureResult>((data, caseId) => (
    <CaptureView data={data} caseId={caseId} />
  )),
  ArchiveSubmission: card<ArchiveSubmission>((data, caseId) => (
    <ArchiveView data={data} caseId={caseId} />
  )),
}
