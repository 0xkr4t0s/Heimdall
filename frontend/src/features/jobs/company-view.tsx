// INV-005: what the company registers said. A lookup first says how each register answered, so a
// register that failed or was not asked is never read as "no such company".

type Party = {
  name: string
  title: string | null
  birth: string | null
  nationality: string | null
  occupation: string | null
  jurisdiction: string | null
  number: string | null
  lei: string | null
  url: string | null
}

type Period = { from: string | null; to: string | null }

export type CompanyLookup = {
  query: string
  read_as: "lei" | "number" | "name"
  sources: {
    source: string
    status: "found" | "nothing" | "not_asked" | "failed"
    detail: string | null
  }[]
  companies: number
  candidates: number
}

export type CompanyRecord = {
  source: string
  name: string
  jurisdiction: string | null
  number: string | null
  lei: string | null
  status: string | null
  legal_form: string | null
  incorporated: string | null
  dissolved: string | null
  address: { full: string } | null
  headquarters: { full: string } | null
  previous_names: string[]
  other_names: string[]
  activities: string[]
  url: string | null
  officers: ({ party: Party; role: string } & Period)[]
  owners: ({
    party: Party
    control: string[]
    percentage: string | null
    ownership_type: string | null
  } & Period)[]
  subsidiaries: Party[]
  subsidiaries_total: number | null
  notes: string[]
}

export type CompanyCandidate = {
  sources: string[]
  name: string
  jurisdiction: string | null
  number: string | null
  lei: string | null
  status: string | null
  address: string | null
  query: string | null
}

const REGISTER: Record<string, string> = {
  companies_house: "Companies House",
  gleif: "GLEIF",
  opencorporates: "OpenCorporates",
}

const STATUS: Record<CompanyLookup["sources"][number]["status"], string> = {
  found: "found",
  nothing: "nothing found",
  not_asked: "not asked",
  failed: "failed",
}

const READ_AS: Record<CompanyLookup["read_as"], string> = {
  lei: "an LEI",
  number: "a register number",
  name: "a name",
}

const register = (source: string) => REGISTER[source] ?? source

function join(parts: (string | null | undefined | false)[]) {
  return parts.filter(Boolean).join(" · ")
}

/** `gb 01234567 · LEI …`, as far as known. */
function identifiers(of: {
  jurisdiction: string | null
  number: string | null
  lei: string | null
}) {
  return join([
    join([of.jurisdiction?.toUpperCase(), of.number]).replace(" · ", " "),
    of.lei && `LEI ${of.lei}`,
  ])
}

function period({ from, to }: Period) {
  if (from && to) return `${from} to ${to}`
  if (to) return `until ${to}`
  return from && `since ${from}`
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
      <dd className="break-words">{children}</dd>
    </div>
  )
}

function Name({ name, url }: { name: string; url: string | null }) {
  if (!url) return <span className="font-medium">{name}</span>
  return (
    <a
      href={url}
      target="_blank"
      rel="noreferrer noopener"
      className="font-medium text-accent-foreground hover:underline"
    >
      {name}
    </a>
  )
}

export function CompanyLookupView({ data }: { data: CompanyLookup }) {
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <p>
        <span className="font-medium">{data.query}</span> read as{" "}
        {READ_AS[data.read_as]}
      </p>
      <dl className="flex flex-col gap-1">
        {data.sources.map((s) => (
          <Row key={s.source} label={register(s.source)}>
            <span className={s.status === "failed" ? "text-warning" : ""}>
              {STATUS[s.status]}
              {s.detail ? `: ${s.detail}` : ""}
            </span>
          </Row>
        ))}
      </dl>
    </div>
  )
}

/** A list of people or companies: those of today open, the former ones folded away. */
function People({
  title,
  items,
  total,
}: {
  title: string
  items: { party: Party; what: string; former: boolean }[]
  /** How many there are, when the register listed fewer. */
  total?: number | null
}) {
  if (!items.length) return null
  const list = (some: typeof items) => (
    <ul className="flex flex-col gap-1">
      {some.map(({ party, what }, i) => (
        <li key={i}>
          <Name name={party.name} url={party.url} />
          <div className="text-muted-foreground">
            {join([
              what,
              party.birth && `born ${party.birth}`,
              party.nationality,
              party.occupation,
              identifiers(party),
            ])}
          </div>
        </li>
      ))}
    </ul>
  )
  const former = items.filter((item) => item.former)
  const today = items.filter((item) => !item.former)
  return (
    <section className="flex flex-col gap-1">
      <h4 className="font-medium">
        {title} ({today.length}
        {total && total > items.length ? ` of ${total.toLocaleString()}` : ""})
      </h4>
      {list(today)}
      {former.length ? (
        <details>
          <summary className="text-muted-foreground">
            {former.length} former
          </summary>
          <div className="mt-1">{list(former)}</div>
        </details>
      ) : null}
    </section>
  )
}

export function CompanyRecordView({ data }: { data: CompanyRecord }) {
  return (
    <div className="flex flex-col gap-2 font-sans break-normal">
      <div>
        <Name name={data.name} url={data.url} />
        <div className="text-muted-foreground">
          {join([register(data.source), identifiers(data)])}
        </div>
      </div>
      <dl className="flex flex-col gap-1">
        {data.status && <Row label="Status">{data.status}</Row>}
        {data.legal_form && <Row label="Legal form">{data.legal_form}</Row>}
        {data.incorporated && (
          <Row label="Incorporated">{data.incorporated}</Row>
        )}
        {data.dissolved && <Row label="Dissolved">{data.dissolved}</Row>}
        {data.address && <Row label="Address">{data.address.full}</Row>}
        {data.headquarters && (
          <Row label="Run from">{data.headquarters.full}</Row>
        )}
        {data.previous_names.length > 0 && (
          <Row label="Earlier names">{data.previous_names.join(" · ")}</Row>
        )}
        {data.other_names.length > 0 && (
          <Row label="Other names">{data.other_names.join(" · ")}</Row>
        )}
        {data.activities.length > 0 && (
          <Row label="Activities">{data.activities.join(" · ")}</Row>
        )}
      </dl>
      <People
        title="Officers"
        items={data.officers.map((o) => ({
          party: o.party,
          what: join([o.role, period(o)]),
          former: o.to !== null,
        }))}
      />
      <People
        title="Owners"
        items={data.owners.map((o) => ({
          party: o.party,
          what: join([
            o.ownership_type && `${o.ownership_type} parent`,
            o.percentage && `${o.percentage}% of shares`,
            ...o.control,
            period(o),
          ]),
          former: o.to !== null,
        }))}
      />
      <People
        title="Subsidiaries"
        total={data.subsidiaries_total}
        items={data.subsidiaries.map((party) => ({
          party,
          what: "",
          former: false,
        }))}
      />
      {data.notes.length > 0 && (
        <ul className="list-disc pl-5 text-muted-foreground">
          {data.notes.map((note, i) => (
            <li key={i}>{note}</li>
          ))}
        </ul>
      )}
    </div>
  )
}

export function CompanyCandidateView({ data }: { data: CompanyCandidate }) {
  return (
    <div className="flex flex-col gap-1 font-sans break-normal">
      <div>
        <span className="font-medium">{data.name}</span>{" "}
        <span className="text-muted-foreground">
          similar name, not looked up
        </span>
      </div>
      <div className="text-muted-foreground">
        {join([
          data.sources.map(register).join(" + "),
          identifiers(data),
          data.status,
          data.address,
        ])}
      </div>
      {data.query && (
        <div>
          To look it up, search for{" "}
          <span className="font-mono break-all">{data.query}</span>
        </div>
      )}
    </div>
  )
}
