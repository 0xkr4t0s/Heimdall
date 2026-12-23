import { card, EvidenceLink, join, Row, Rows, type View } from "./parts"

// INV-012: what the number plate services said. A lookup first says how each one answered, so a
// service that failed or was not asked is never read as "no such vehicle".

type PlateLookup = {
  plate: string
  country: string
  state: string | null
  services: {
    service: string
    title: string
    status: "found" | "nothing" | "not_asked" | "failed"
    detail: string | null
    needs_key: boolean
  }[]
  vehicles: number
}

type VehicleRecord = {
  service: string
  title: string
  plate: string
  country: string
  state: string | null
  make: string | null
  model: string | null
  variant: string | null
  year: string | null
  colour: string | null
  vehicle_type: string | null
  body: string | null
  fuel: string | null
  engine_size: string | null
  vin: string | null
  first_registered: string | null
  status: string | null
  inspection_until: string | null
  region: string | null
  reported_stolen: boolean | null
  details: { label: string; value: string }[]
  evidence_sha256: string | null
}

const STATUS: Record<PlateLookup["services"][number]["status"], string> = {
  found: "found the vehicle",
  nothing: "no such vehicle",
  not_asked: "not asked",
  failed: "failed",
}

const where = (of: { country: string; state: string | null }) =>
  join([of.country, of.state])

function LookupView({ data }: { data: PlateLookup }) {
  return (
    <div className="flex flex-col gap-1">
      <p>
        <span className="font-mono font-medium">{data.plate}</span> ·{" "}
        {where(data)}
      </p>
      <dl className="flex flex-col gap-1">
        {data.services.map((s) => (
          <Row key={s.service} label={s.title}>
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

function VehicleView({
  data,
  caseId,
}: {
  data: VehicleRecord
  caseId: string
}) {
  return (
    <div className="flex flex-col gap-2">
      <div>
        <div className="font-medium">
          {[data.make, data.model, data.variant].filter(Boolean).join(" ") ||
            "Vehicle of unknown make"}
        </div>
        <div className="text-muted-foreground">
          {join([data.plate, where(data), data.title])}
        </div>
      </div>
      {data.reported_stolen ? (
        <p className="rounded-md bg-secondary px-2 py-1 font-medium">
          Reported stolen
        </p>
      ) : null}
      <Rows
        rows={[
          ["Year", data.year],
          ["Colour", data.colour],
          ["Type", join([data.vehicle_type, data.body])],
          ["Fuel", data.fuel],
          ["Engine", data.engine_size],
          ["Chassis no.", data.vin],
          ["Registered", data.first_registered],
          ["Region", data.region],
          ["Status", data.status],
          ["Inspection", data.inspection_until],
          ...data.details.map((d): [string, string] => [d.label, d.value]),
        ]}
      />
      {data.evidence_sha256 ? (
        <EvidenceLink sha256={data.evidence_sha256} caseId={caseId} />
      ) : null}
    </div>
  )
}

export const vehicleViews: Record<string, View> = {
  PlateLookup: card<PlateLookup>((data) => <LookupView data={data} />),
  VehicleRecord: card<VehicleRecord>((data, caseId) => (
    <VehicleView data={data} caseId={caseId} />
  )),
}
