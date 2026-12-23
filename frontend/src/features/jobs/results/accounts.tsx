import {
  type CompanyCandidate,
  CompanyCandidateView,
  type CompanyLookup,
  CompanyLookupView,
  type CompanyRecord,
  CompanyRecordView,
} from "../company-view"
import { Row, type View, card } from "./parts"

export type AccountAvatar = {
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

export type AccountHit = {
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

export type EmailAccount = {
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

export type BreachHit = {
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

export type PhoneNumber = {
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

// The case's own copy, from this origin.
export function AvatarView({
  data,
  caseId,
}: {
  data: AccountAvatar
  caseId: string
}) {
  return (
    <div className="flex items-center gap-3">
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

// The avatar is only named, never loaded: the browser makes no request to a third party (06 §5).
export function AccountView({ data }: { data: AccountHit }) {
  const via =
    data.depth > 0 ? ` · found via ${data.searched} (hop ${data.depth})` : ""
  const discovered = Object.entries(data.discovered).filter(
    ([value]) => value.toLowerCase() !== data.username.toLowerCase()
  )
  return (
    <div className="flex flex-col gap-1">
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

export function BreachView({ data }: { data: BreachHit }) {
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
    <div className="flex flex-col gap-1">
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

export function PhoneView({ data }: { data: PhoneNumber }) {
  const shared = data.possible_countries
  return (
    <div className="flex flex-col gap-2">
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

export function EmailAccountView({ data }: { data: EmailAccount }) {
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
    <div className="flex flex-col gap-1">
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

export const accountViews: Record<string, View> = {
  AccountHit: card<AccountHit>((data) => <AccountView data={data} />),
  AccountAvatar: card<AccountAvatar>((data, caseId) => (
    <AvatarView data={data} caseId={caseId} />
  )),
  EmailAccount: card<EmailAccount>((data) => <EmailAccountView data={data} />),
  PhoneNumber: card<PhoneNumber>((data) => <PhoneView data={data} />),
  BreachHit: card<BreachHit>((data) => <BreachView data={data} />),
  CompanyLookup: card<CompanyLookup>((data) => (
    <CompanyLookupView data={data} />
  )),
  CompanyRecord: card<CompanyRecord>((data) => (
    <CompanyRecordView data={data} />
  )),
  CompanyCandidate: card<CompanyCandidate>((data) => (
    <CompanyCandidateView data={data} />
  )),
}
