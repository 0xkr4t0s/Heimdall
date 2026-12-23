import { shortHash } from "@/lib/format"
import {
  type Column,
  EvidenceLink,
  Muted,
  Outside,
  Row,
  Rows,
  type View,
  When,
  card,
  count,
  dayOf,
  join,
  table,
} from "./parts"

export type PassiveDnsHit = {
  domain: string
  ip_address: string
  seen_at: string | null
  resolver: string | null
}

export type HostReport = {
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

export function PassiveDnsView({ data }: { data: PassiveDnsHit }) {
  return (
    <div>
      <span className="font-medium break-all">{data.domain}</span> at{" "}
      <span className="font-medium break-all">{data.ip_address}</span>
      <div className="text-muted-foreground">
        {data.seen_at ? `Seen ${data.seen_at.slice(0, 10)}` : "No date given"}
        {data.resolver ? ` · ${data.resolver}` : ""}
      </div>
    </div>
  )
}

export function HostView({ data }: { data: HostReport }) {
  const network = [data.network, data.asn].filter(Boolean).join(" · ")
  return (
    <div className="flex flex-col gap-2">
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

type DnsRecord = { name: string; rrtype: string; value: string; ttl: number }

type DnsRecordSet = {
  domain: string
  rrtype: string
  values: string[]
  evidence_sha256: string
}

type Contact = {
  handle: string | null
  name: string | null
  org: string | null
  email: string | null
  country: string | null
}

type RdapDomain = {
  ldh_name: string
  handle: string | null
  status: string[]
  registered_at: string | null
  expires_at: string | null
  changed_at: string | null
  nameservers: string[]
  dnssec: boolean | null
  registrar: string | null
  registrar_iana_id: string | null
  abuse_email: string | null
  registrant: Contact | null
  registrar_url: string | null
  source_url: string
}

function RdapView({ data }: { data: RdapDomain }) {
  const { registrant } = data
  return (
    <div className="flex flex-col gap-1">
      <div className="font-medium wrap-anywhere">{data.ldh_name}</div>
      <Rows
        rows={[
          [
            "Registrar",
            join([
              data.registrar,
              data.registrar_iana_id && `IANA ${data.registrar_iana_id}`,
            ]),
          ],
          [
            "Registrant",
            registrant
              ? join([
                  registrant.name,
                  registrant.org,
                  registrant.email,
                  registrant.country,
                ]) || "withheld"
              : "not given",
          ],
          [
            "Registered",
            data.registered_at && <When at={data.registered_at} />,
          ],
          ["Changed", data.changed_at && <When at={data.changed_at} />],
          ["Expires", data.expires_at && <When at={data.expires_at} />],
          ["Name servers", data.nameservers.join(", ")],
          ["Status", data.status.join(", ")],
          [
            "DNSSEC",
            data.dnssec == null ? "" : data.dnssec ? "Signed" : "Not signed",
          ],
          ["Report abuse", data.abuse_email],
          ["Record from", data.source_url],
        ]}
      />
    </div>
  )
}

type CtSubdomain = {
  name: string
  wildcard: boolean
  certificates: number
  earliest_not_before: string | null
  latest_not_after: string | null
}

type CtListing = {
  crtsh_id: number
  issuer: string | null
  serial: string | null
  subject: string | null
  names: string[]
  not_before: string | null
  not_after: string | null
  entry_timestamp: string | null
  evidence_sha256: string
}

type CtCertificate = CtListing & { sha256: string; precertificate: boolean }

/** `C=US, O=Let's Encrypt, CN=R11` as `Let's Encrypt R11`. */
export function issuerName(issuer: string | null) {
  if (!issuer) return ""
  const part = (key: string) =>
    new RegExp(`(?:^|,\\s*)${key}=(?:"([^"]*)"|([^,]*))`)
      .exec(issuer)
      ?.slice(1)
      .find(Boolean)
  return [part("O"), part("CN")].filter(Boolean).join(" ") || issuer
}

const certificateColumns: Column<CtListing & { precertificate?: boolean }>[] = [
  {
    head: "Names",
    cell: (c) => (
      <>
        {c.names.slice(0, 8).join(", ") || c.subject}
        {c.names.length > 8 ? ` and ${c.names.length - 8} more` : ""}
        {c.precertificate ? <Muted>Precertificate</Muted> : null}
      </>
    ),
  },
  {
    head: "Issuer",
    cell: (c) =>
      c.issuer && <span title={c.issuer}>{issuerName(c.issuer)}</span>,
  },
  { head: "Valid from", cell: (c) => dayOf(c.not_before) },
  { head: "Valid to", cell: (c) => dayOf(c.not_after) },
  { head: "Logged", cell: (c) => dayOf(c.entry_timestamp) },
  {
    head: "crt.sh",
    cell: (c) => (
      <Outside href={`https://crt.sh/?id=${c.crtsh_id}`}>
        {String(c.crtsh_id)}
      </Outside>
    ),
  },
  {
    head: "Evidence",
    cell: (c, caseId) => (
      <EvidenceLink sha256={c.evidence_sha256} caseId={caseId} />
    ),
  },
]

type Network = {
  asn: string
  name: string | null
  prefix: string | null
  registry: string | null
  registry_country: string | null
  allocated: string | null
}

type IpProfile = {
  ip: string
  reverse_dns: { name: string; leads_back: boolean | null }[]
  networks: Network[]
  holder: {
    name: string | null
    kind: string | null
    domain: string | null
    range: string | null
    abuse_email: string | null
  } | null
  hosting_provider: string | null
  is_hosting: boolean | null
  flags: string[]
  location: {
    country: string | null
    region: string | null
    city: string | null
    latitude: number | null
    longitude: number | null
    accuracy: string | null
  } | null
  network: Network | null
  missing: string[]
  dns_evidence_sha256: string | null
  owner_evidence_sha256: string | null
}

// The location is where a database places the address, so the view says it is an estimate.
function IpView({ data, caseId }: { data: IpProfile; caseId: string }) {
  const { holder, location } = data
  const networks = data.networks.length
    ? data.networks
    : data.network
      ? [data.network]
      : []
  return (
    <div className="flex flex-col gap-1">
      <div className="font-medium wrap-anywhere">{data.ip}</div>
      <dl className="flex flex-col gap-1">
        {holder && (
          <Row label="Held by">
            {join([holder.name, holder.kind, holder.domain, holder.range]) ||
              "not named"}
          </Row>
        )}
        {holder?.abuse_email && (
          <Row label="Report abuse">{holder.abuse_email}</Row>
        )}
        {networks.map((n) => (
          <Row key={`${n.asn} ${n.prefix}`} label="Network">
            {join([
              n.asn,
              n.name,
              n.prefix,
              n.registry_country && `registered in ${n.registry_country}`,
              n.allocated && `since ${n.allocated}`,
            ])}
          </Row>
        ))}
        {data.is_hosting != null && (
          <Row label="Hosting">
            {data.is_hosting
              ? (data.hosting_provider ?? "a hosting provider's address")
              : "not a hosting provider's address"}
          </Row>
        )}
        {data.flags.length > 0 && (
          <Row label="Also called">
            {data.flags.join(", ").replaceAll("_", " ")}
          </Row>
        )}
        {data.reverse_dns.map((r) => (
          <Row key={r.name} label="Reverse name">
            {r.name}
            <span className="text-muted-foreground">
              {r.leads_back == null
                ? " (not checked back)"
                : r.leads_back
                  ? " (leads back to this address)"
                  : " (does not lead back to this address)"}
            </span>
          </Row>
        ))}
        {location && (
          <Row label="Location">
            {join([
              [location.city, location.region, location.country]
                .filter(Boolean)
                .join(", "),
              location.latitude != null &&
                location.longitude != null &&
                `${location.latitude}, ${location.longitude}`,
              location.accuracy,
            ]) || "unknown"}{" "}
            <span className="text-muted-foreground">(an estimate)</span>
          </Row>
        )}
        {data.missing.map((what) => (
          <Row key={what} label="Missing">
            {what}
          </Row>
        ))}
        {data.dns_evidence_sha256 && (
          <Row label="DNS answers">
            <EvidenceLink sha256={data.dns_evidence_sha256} caseId={caseId} />
          </Row>
        )}
        {data.owner_evidence_sha256 && (
          <Row label="Owner record">
            <EvidenceLink sha256={data.owner_evidence_sha256} caseId={caseId} />
          </Row>
        )}
      </dl>
    </div>
  )
}

export const networkViews: Record<string, View> = {
  DnsRecord: table<DnsRecord>("DNS record", "DNS records", [
    { head: "Type", cell: (r) => r.rrtype },
    { head: "Name", cell: (r) => r.name },
    { head: "Value", cell: (r) => r.value },
    { head: "Kept for", cell: (r) => count(r.ttl, "second") },
  ]),
  DnsRecordSet: table<DnsRecordSet>(
    "record type watched",
    "record types watched",
    [
      { head: "Domain", cell: (r) => r.domain },
      { head: "Type", cell: (r) => r.rrtype },
      {
        head: "Values now",
        cell: (r) =>
          r.values.length ? (
            <ul>
              {r.values.map((v) => (
                <li key={v}>{v}</li>
              ))}
            </ul>
          ) : (
            "none"
          ),
      },
      {
        head: "Evidence",
        cell: (r, caseId) => (
          <EvidenceLink sha256={r.evidence_sha256} caseId={caseId} />
        ),
      },
    ]
  ),
  RdapDomain: card<RdapDomain>((data) => <RdapView data={data} />),
  CtSubdomain: table<CtSubdomain>(
    "name in certificates",
    "names in certificates",
    [
      {
        head: "Name",
        cell: (s) => (
          <>
            {s.name}
            {s.wildcard ? <Muted>and every name under it</Muted> : null}
          </>
        ),
      },
      {
        head: "Certificates",
        cell: (s) => s.certificates.toLocaleString("en"),
      },
      { head: "First valid", cell: (s) => dayOf(s.earliest_not_before) },
      { head: "Last valid", cell: (s) => dayOf(s.latest_not_after) },
    ]
  ),
  CtListing: table<CtListing>(
    "certificate listed",
    "certificates listed",
    certificateColumns
  ),
  CtCertificate: table<CtCertificate>("certificate", "certificates", [
    ...certificateColumns.slice(0, -1),
    {
      head: "SHA-256",
      cell: (c) => (
        <span className="font-mono" title={c.sha256}>
          {shortHash(c.sha256)}
        </span>
      ),
    },
    ...certificateColumns.slice(-1),
  ]),
  IpProfile: card<IpProfile>((data, caseId) => (
    <IpView data={data} caseId={caseId} />
  )),
  PassiveDnsHit: card<PassiveDnsHit>((data) => <PassiveDnsView data={data} />),
  HostReport: card<HostReport>((data) => <HostView data={data} />),
}
