import type { QueryClient } from "@tanstack/react-query"

import {
  createEntity,
  explore,
  getEvidence,
  getTrack,
  getVesselTrack,
  uploadEvidence,
} from "@/api/gen/sdk.gen"
import type {
  EntityIn,
  ExploreItem,
  NearbyHit,
  NearbyIn,
} from "@/api/gen/types.gen"
import { invalidateGraph } from "@/features/entities/invalidate"
import {
  evidenceUrl,
  formatDistance,
  formatLatLon,
} from "@/features/geolocate/model"
import { doubt, pageOf, placeText, timeText, typeOfShip } from "./model"

// GEO-030: a hit becomes part of the case with its evidence. The order lets a half-finished add be
// done again without doubles: the file (the same bytes are one file of a case), what stands for the
// file in the graph (found by its hash), then what the hit is, which carries the hit's own id.

/** How the case's graph names a hit. What moves can come again, so its time is part of it. */
export const recordId = (hit: NearbyHit) =>
  hit.kind === "aircraft" || hit.kind === "ship"
    ? `nearby:${hit.id}@${hit.from ?? hit.to ?? ""}`
    : `nearby:${hit.id}`

/** A picture is no event: what stands for its file in the graph is the whole entity. */
const isFile = (hit: NearbyHit) =>
  hit.kind === "media" || hit.kind === "satellite_scene"

/** What such a file is found again by. A scene's record differs with the question, its address doesn't. */
const fileKey = (
  hit: NearbyHit
): ["contentHash" | "sourceUrl", string] | null => {
  if (hit.kind === "satellite_scene") {
    const url = pageOf(hit)
    return url ? ["sourceUrl", url] : null
  }
  return hit.evidence_sha256 ? ["contentHash", hit.evidence_sha256] : null
}

const AT_ONCE = 250

/** The entities of the case that say one of `values` in `prop`, by that value. */
async function entitiesWith(
  caseId: string,
  of: "things" | "links",
  prop: string,
  values: string[],
  signal?: AbortSignal
): Promise<Map<string, ExploreItem>> {
  const found = new Map<string, ExploreItem>()
  for (let at = 0; at < values.length; at += AT_ONCE) {
    const is = values.slice(at, at + AT_ONCE)
    let cursor: string | null = null
    do {
      const { data } = (await explore({
        body: {
          set: {
            find: {
              of,
              where: [{ case: [caseId] }, { value: { props: [prop], is } }],
            },
          },
          columns: of === "links" ? [prop, "subject"] : [prop],
          limit: 500,
          ...(cursor ? { cursor } : {}),
        },
        signal,
        throwOnError: true,
      })) as { data: { items: ExploreItem[]; next_cursor: string | null } }
      for (const item of data.items)
        for (const { value } of item.values[prop]?.values ?? [])
          if (!found.has(value)) found.set(value, item)
      cursor = data.next_cursor
    } while (cursor)
  }
  return found
}

/** The entity to open in the graph for each hit the case has already, by the hit's id. */
export async function addedOf(
  caseId: string,
  hits: NearbyHit[],
  signal?: AbortSignal
): Promise<Map<string, string>> {
  const moving = hits.filter((h) => h.kind === "aircraft" || h.kind === "ship")
  const files = hits.flatMap((hit) => {
    const key = isFile(hit) ? fileKey(hit) : null
    return key ? [{ hit, prop: key[0], value: key[1] }] : []
  })
  const valuesOf = (prop: string) => [
    ...new Set(files.filter((f) => f.prop === prop).map((f) => f.value)),
  ]
  const events = hits.filter((h) => !isFile(h) && !moving.includes(h))
  const [links, things, contentHash, sourceUrl] = await Promise.all([
    entitiesWith(caseId, "links", "recordId", moving.map(recordId), signal),
    entitiesWith(caseId, "things", "recordId", events.map(recordId), signal),
    entitiesWith(
      caseId,
      "things",
      "contentHash",
      valuesOf("contentHash"),
      signal
    ),
    entitiesWith(caseId, "things", "sourceUrl", valuesOf("sourceUrl"), signal),
  ])
  const added = new Map<string, string>()
  for (const hit of moving) {
    const link = links.get(recordId(hit))
    if (link)
      added.set(hit.id, link.values.subject?.values[0]?.entity?.id ?? link.id)
  }
  for (const hit of events) {
    const thing = things.get(recordId(hit))
    if (thing) added.set(hit.id, thing.id)
  }
  for (const { hit, prop, value } of files) {
    const file = { contentHash, sourceUrl }[prop].get(value)
    if (file) added.set(hit.id, file.id)
  }
  return added
}

// ---------- the file ----------

type Saved = { sha256: string; name: string; mime: string; note: string }

async function trackOf(hit: NearbyHit): Promise<unknown> {
  // A single position has no length to ask about.
  const around = (iso: string | null, by: number) =>
    iso === null ? undefined : new Date(Date.parse(iso) + by).toISOString()
  const span = { from: around(hit.from, -60_000), to: around(hit.to, 60_000) }
  if (hit.source === "aircraft")
    return (
      await getTrack({
        query: { id: String(hit.details.icao24), ...span },
        throwOnError: true,
      })
    ).data
  if (hit.source === "ships")
    return (
      await getVesselTrack({
        query: { mmsi: String(hit.details.mmsi), ...span },
        throwOnError: true,
      })
    ).data
  return null
}

/** What Heimdall holds about the hit, written down: positions the collector stored are no evidence yet. */
async function written(
  caseId: string,
  question: NearbyIn,
  hit: NearbyHit,
  source: string
): Promise<Saved> {
  const track = await trackOf(hit)
  const name = `nearby-${hit.id.replace(/[^a-zA-Z0-9]+/g, "-")}.json`
  const record = {
    what: "A result of Heimdall's search for what else was at a place at a time",
    source,
    question,
    hit,
    ...(track ? { track } : {}),
  }
  const file = new File([`${JSON.stringify(record, null, 2)}\n`], name, {
    type: "application/json",
  })
  const { data } = await uploadEvidence({
    path: { case_id: caseId },
    body: { file },
    throwOnError: true,
  })
  return {
    sha256: data.sha256,
    name: data.original_name ?? name,
    mime: data.mime,
    note: `What Heimdall held about ${hit.title}, saved from ${source}.`,
  }
}

async function evidenceOf(
  caseId: string,
  question: NearbyIn,
  hit: NearbyHit,
  source: string
): Promise<Saved> {
  const sha256 = hit.evidence_sha256
  if (!hit.case || !sha256) return written(caseId, question, hit, source)
  const { data: item } = await getEvidence({
    path: { sha256 },
    query: { case_id: hit.case.id },
    throwOnError: true,
  })
  const name = item.original_name ?? `${sha256.slice(0, 12)}`
  if (hit.case.id === caseId)
    return { sha256, name, mime: item.mime, note: `From ${source}.` }
  const answer = await fetch(evidenceUrl(sha256, hit.case.id), {
    credentials: "same-origin",
  })
  if (!answer.ok)
    throw new Error(
      `The evidence couldn't be read from the case “${hit.case.title}” (${answer.status}).`
    )
  const copy = await uploadEvidence({
    path: { case_id: caseId },
    body: { file: new File([await answer.blob()], name, { type: item.mime }) },
    throwOnError: true,
  })
  if (copy.data.sha256 !== sha256)
    throw new Error(
      "The copy of the evidence isn't the same file, so nothing was added to the graph."
    )
  return {
    sha256,
    name,
    mime: item.mime,
    note: `From ${source}, copied from the case “${hit.case.title}”.`,
  }
}

// ---------- the graph ----------

/** As FollowTheMoney writes a moment: UTC, to the second. */
const ftmDate = (iso: string | null) =>
  iso === null ? null : new Date(iso).toISOString().slice(0, 19)

function props(
  values: Record<string, string | null | undefined>
): EntityIn["properties"] {
  return Object.fromEntries(
    Object.entries(values).flatMap(([k, v]) => (v ? [[k, [v]]] : []))
  )
}

const known = (v: unknown): string | null =>
  typeof v === "string" || typeof v === "number" ? String(v).trim() : null

/** A ship's IMO number when its check digit is right; the graph takes no other. */
export function imoOf(value: unknown): string | null {
  const digits = known(value)?.replace(/^IMO\s*/i, "") ?? ""
  if (!/^\d{7}$/.test(digits)) return null
  const sum = [...digits.slice(0, 6)].reduce(
    (total, d, i) => total + Number(d) * (7 - i),
    0
  )
  return sum % 10 === Number(digits[6]) ? digits : null
}

/** What moved, as an entity that meets the same aircraft or ship when the case has it. */
export function moverEntity(hit: NearbyHit): EntityIn {
  const d = hit.details
  if (hit.kind === "aircraft") {
    const icao24 = known(d.icao24)?.toLowerCase() ?? ""
    const registration = known(d.registration)
    return {
      schema: "HdAirplane",
      properties: props({
        icao24: /^[0-9a-f]{6}$/.test(icao24) ? icao24 : null,
        registrationNumber: registration,
        type: known(d.type_code),
        // Its callsign is of one flight, so it doesn't name the aircraft.
        name: registration ?? (icao24 ? `Aircraft ${icao24}` : hit.title),
      }),
    }
  }
  const mmsi = known(d.mmsi) ?? ""
  return {
    schema: "Vessel",
    properties: props({
      mmsi: /^\d{9}$/.test(mmsi) ? mmsi : null,
      imoNumber: imoOf(d.imo),
      callSign: known(d.callsign),
      type: typeOfShip(hit),
      name: known(d.name) || (mmsi ? `Ship ${mmsi}` : hit.title),
    }),
  }
}

/** Where and when, and how sure that is, in the graph's words for the hit. */
export function summaryOf(
  hit: NearbyHit,
  question: NearbyIn,
  source: string
): string {
  const asked = question.point
    ? formatLatLon([question.point.lon, question.point.lat])
    : "the area asked about"
  const where =
    hit.position_basis === "covers"
      ? `Covers ${asked}`
      : `At ${formatLatLon([hit.lon, hit.lat])}, ${formatDistance(hit.distance_m)} from ${asked}`
  const unsure = doubt(hit)
  return [
    `${hit.title}.`,
    `${where}.`,
    placeText(hit),
    timeText(hit),
    ...(unsure ? [`${unsure}.`] : []),
    `Source: ${source}.`,
  ].join(" ")
}

/** What happened, as an event that cites the file. */
export function eventEntity(
  hit: NearbyHit,
  document: string,
  summary: string
): EntityIn {
  const d = hit.details
  const start = ftmDate(hit.from)
  const end = ftmDate(hit.to)
  const common = {
    recordId: recordId(hit),
    summary,
    proof: document,
    sourceUrl: known(d.url),
  }
  if (hit.kind === "conflict_event" && known(d.source) && known(d.event_id))
    // The words the search itself uses, so that its entity and this one are the same.
    return {
      schema: "HdConflictEvent",
      properties: props({
        ...common,
        name: [known(d.event_type), known(d.place)].filter(Boolean).join(", "),
        source: known(d.source),
        sourceEventId: known(d.event_id),
        eventType: known(d.event_type),
        location: known(d.place),
        startDate: known(d.date),
      }),
    }
  return {
    schema: "Event",
    properties: props({
      ...common,
      name: hit.title,
      startDate: start,
      endDate: end === start ? null : end,
    }),
  }
}

async function create(caseId: string, body: EntityIn): Promise<string> {
  const { data } = await createEntity({
    path: { case_id: caseId },
    body,
    throwOnError: true,
  })
  return data.id
}

async function documentOf(
  caseId: string,
  hit: NearbyHit,
  file: Saved,
  summary: string
): Promise<string> {
  const found = await entitiesWith(caseId, "things", "contentHash", [
    file.sha256,
  ])
  const there = found.get(file.sha256)
  if (there) return there.id
  const kind = hit.details.media_kind
  return create(caseId, {
    schema:
      hit.kind !== "media" ? "Document" : kind === "video" ? "Video" : "Image",
    properties: props({
      contentHash: file.sha256,
      fileName: file.name,
      mimeType: file.mime,
      ...(hit.kind === "satellite_scene"
        ? { title: hit.title, date: ftmDate(hit.from), sourceUrl: pageOf(hit) }
        : {}),
      summary: isFile(hit) ? `${summary} ${file.note}` : file.note,
    }),
  })
}

/** Adds a hit to the case and gives the entity to open in the graph. */
export async function addHit(input: {
  caseId: string
  question: NearbyIn
  hit: NearbyHit
  source: string
}): Promise<string> {
  const { caseId, question, hit, source } = input
  const summary = summaryOf(hit, question, source)
  // Another window may have added it since the page looked.
  const there = (await addedOf(caseId, [hit])).get(hit.id)
  if (there) return there
  const file = await evidenceOf(caseId, question, hit, source)
  const document = await documentOf(caseId, hit, file, summary)
  if (isFile(hit)) return document
  if (hit.kind !== "aircraft" && hit.kind !== "ship")
    return create(caseId, eventEntity(hit, document, summary))
  const entity = await create(caseId, moverEntity(hit))
  await create(caseId, {
    schema: "HdAppearsIn",
    properties: props({
      subject: entity,
      document,
      startDate: ftmDate(hit.from),
      endDate: ftmDate(hit.to),
      summary,
      recordId: recordId(hit),
    }),
  })
  return entity
}

const EVIDENCE_QUERIES = new Set([
  "listEvidence",
  "listEvidenceGroups",
  "getEvidence",
])

/** Reads again what an added hit changes, also after a failure that got half-way. */
export function refreshAfterAdd(queryClient: QueryClient) {
  return Promise.all([
    invalidateGraph(queryClient),
    queryClient.invalidateQueries({
      predicate: (q) => {
        const id = (q.queryKey[0] as { _id?: string } | undefined)?._id ?? ""
        return EVIDENCE_QUERIES.has(id) || id === "nearbyAdded"
      },
    }),
  ])
}
