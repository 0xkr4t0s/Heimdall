import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import type { FeatureCollection } from "geojson"
import type * as maplibregl from "maplibre-gl"

import { getMapConfigOptions } from "@/api/gen/@tanstack/react-query.gen"
import type {
  ExploreChain,
  ExploreItem,
  MediaTimeline,
  QuestionOut,
  QuestionStep,
} from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  nameOfThing,
  sentenceOf,
  sentenceText,
} from "@/features/connections/model"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { nameOf, valueText, type Words } from "@/features/explore/model"
import { useVocabulary } from "@/features/explore/use-words"
import { schemaLabel } from "@/features/graph/model"
import { boundsOfPoints } from "@/features/map/case-map"
import { MapView } from "@/features/map/map-view"
import { estimateText } from "@/features/timeline/model"
import { formatTime } from "@/lib/format"
import { token } from "@/lib/theme-tokens"
import {
  caseOf,
  inputOf,
  isObject,
  leftOutOf,
  numberOf,
  rowsOf,
  textOf,
  type Json,
} from "./model"

const link = "text-accent-foreground hover:underline"

/**
 * What the model was given. It is stored as JSON and can have been cut anywhere, so it is read with
 * care: a part that can't be read is left out here and still stands in the whole at the end.
 */
export function StepResult({
  step,
  question,
  words,
}: {
  step: QuestionStep
  question: QuestionOut
  words: Words
}) {
  const result = step.result ?? {}
  return (
    <>
      <Shown step={step} result={result} question={question} words={words} />
      <details>
        <summary className="w-fit cursor-pointer text-sm text-muted-foreground">
          Exactly what was asked and what the model was given
        </summary>
        <pre
          tabIndex={0}
          aria-label="Search and result as JSON"
          className="mt-2 max-h-80 overflow-auto rounded-lg border bg-muted p-3 font-mono text-xs break-words whitespace-pre-wrap"
        >
          {JSON.stringify({ [step.tool]: inputOf(step), result }, null, 2)}
        </pre>
      </details>
    </>
  )
}

function Shown({
  step,
  result,
  question,
  words,
}: {
  step: QuestionStep
  result: Json
  question: QuestionOut
  words: Words
}) {
  if (result.too_large)
    return (
      <p>There was too much to show. The model was told to ask for less.</p>
    )
  switch (step.tool) {
    case "find":
      return (
        <Found
          result={result}
          columns={inputOf(step).columns}
          showCase={caseOf(question) === undefined}
          words={words}
        />
      )
    case "count":
      return <Counts result={result} words={words} />
    case "find_chains":
      return <Chains result={result} />
    case "most_connected":
      return (
        <Rows list={result.items}>
          {(row) => {
            const entity = isObject(row.entity) ? row.entity : {}
            return (
              <>
                <EntityLink entity={entity} />
                <Aside>
                  linked to {(numberOf(row.things) ?? 0).toLocaleString("en")}
                </Aside>
              </>
            )
          }}
        </Rows>
      )
    case "look_at":
      return <OneThing result={result} />
    case "search_text":
      return (
        <Rows list={result.hits} none="Nothing has these words.">
          {(hit) => <Hit hit={hit} />}
        </Rows>
      )
    case "timeline":
      return (
        <Rows list={result.media} none="No picture or video from then.">
          {(row) => {
            const best = isObject(row.best) ? row.best : null
            return (
              <>
                <FileLink
                  sha256={textOf(row.sha256)}
                  caseId={textOf(result.case_id)}
                  name={textOf(row.name)}
                />
                <Aside>{best ? madeText(best) : null}</Aside>
              </>
            )
          }}
        </Rows>
      )
    case "read_evidence":
      return <Passages result={result} />
    case "nearby":
      return <Nearby result={result} />
    case "list_cases":
      return (
        <Rows list={result.cases}>
          {(row) => (
            <Link
              to="/cases/$caseId"
              params={{ caseId: textOf(row.id) }}
              className={link}
            >
              {textOf(row.title)}
            </Link>
          )}
        </Rows>
      )
    default:
      return null
  }
}

/** When a picture or video was made, in words. */
const madeText = (best: Json) =>
  estimateText({
    ...(best as MediaTimeline["best"]),
    earliest: textOf(best.earliest) || null,
    latest: textOf(best.latest) || null,
    // Only how many there are is said.
    windows: Array.from(
      { length: rowsOf(best.windows).length + leftOutOf(best.windows) },
      () => ({ start: null, end: null })
    ),
  })

const SHOWN = 10

/** A list with its first few rows, the rest on a click, and how many were left out of it. */
function Rows({
  list,
  none = "Nothing was found.",
  children,
}: {
  list: unknown
  none?: string
  children: (row: Json) => React.ReactNode
}) {
  const [all, setAll] = React.useState(false)
  const rows = rowsOf(list)
  if (!rows.length) return <p className="text-muted-foreground">{none}</p>
  const more = rows.length - SHOWN
  return (
    <div className="flex flex-col items-start gap-2">
      <ul className="w-full divide-y">
        {(all ? rows : rows.slice(0, SHOWN)).map((row, n) => (
          <li
            key={n}
            className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-0.5 py-1.5 break-words"
          >
            {children(row)}
          </li>
        ))}
      </ul>
      {more > 0 && !all ? (
        <Button variant="outline" size="xs" onClick={() => setAll(true)}>
          Show {more} more
        </Button>
      ) : null}
      <CutNote list={list} />
    </div>
  )
}

function CutNote({ list }: { list: unknown }) {
  const cut = leftOutOf(list)
  return cut ? (
    <p className="text-sm text-muted-foreground">
      {cut.toLocaleString("en")} more were found and not given to the model.
    </p>
  ) : null
}

const Aside = ({ children }: { children: React.ReactNode }) => (
  <span className="min-w-0 text-sm text-muted-foreground">{children}</span>
)

function EntityLink({ entity, name }: { entity: Json; name?: string }) {
  const id = textOf(entity.id)
  const text =
    name || textOf(entity.caption) || schemaLabel(textOf(entity.schema))
  return id ? (
    <Link to="/entities/$entityId" params={{ entityId: id }} className={link}>
      {text}
    </Link>
  ) : (
    <span>{text}</span>
  )
}

function FileLink({
  sha256,
  caseId,
  name,
}: {
  sha256: string
  caseId: string
  name: string
}) {
  const text = name || "A file without a name"
  return caseId && sha256 ? (
    <EvidenceLink caseId={caseId} sha256={sha256} className={link}>
      {text}
    </EvidenceLink>
  ) : (
    <span>{text}</span>
  )
}

/** The values of a cell, as far as they weren't cut. */
function cellText(cell: unknown, kind: string | undefined): string {
  const values = isObject(cell) ? rowsOf(cell.values) : []
  return values
    .map((v) =>
      isObject(v.entity)
        ? textOf(v.entity.caption)
        : valueText(kind, textOf(v.value))
    )
    .filter(Boolean)
    .join(", ")
}

function Found({
  result,
  columns,
  showCase,
  words,
}: {
  result: Json
  columns: unknown
  showCase: boolean
  words: Words
}) {
  const vocabulary = useVocabulary()
  const asked = Array.isArray(columns) ? columns.map(textOf) : []
  const rows = rowsOf(result.items)
  const total = numberOf(result.total) ?? 0
  return (
    <>
      <Rows list={result.items} none="Nothing passes all of these tests.">
        {(row) => {
          const cells = isObject(row.values) ? row.values : {}
          // Its values as they are drawn, without what was cut from them.
          const item = {
            ...row,
            values: Object.fromEntries(
              Object.entries(cells).map(([prop, cell]) => [
                prop,
                { values: isObject(cell) ? rowsOf(cell.values) : [] },
              ])
            ),
          } as unknown as ExploreItem
          const facts = [
            schemaLabel(textOf(row.schema)),
            showCase && isObject(row.case) ? textOf(row.case.title) : "",
            ...asked.map((prop) => {
              const text = cellText(cells[prop], words.kind(prop))
              return text && `${words.prop(prop)}: ${text}`
            }),
          ].filter(Boolean)
          return (
            <>
              <EntityLink entity={row} name={nameOf(item, vocabulary.data)} />
              <Aside>{facts.join(" · ")}</Aside>
            </>
          )
        }}
      </Rows>
      {total > rows.length + leftOutOf(result.items) ? (
        <p className="text-sm text-muted-foreground">
          The model was given {rows.length.toLocaleString("en")} of{" "}
          {total.toLocaleString("en")}.
        </p>
      ) : null}
    </>
  )
}

function Counts({ result, words }: { result: Json; words: Words }) {
  return (
    <div className="flex flex-wrap gap-x-10 gap-y-4">
      {rowsOf(result.counts).map((count, n) => {
        const by = isObject(count.by) ? count.by : {}
        const key = isObject(by.by) ? by.by : {}
        const prop = textOf(key.prop)
        const title = prop
          ? words.prop(prop)
          : schemaLabel(textOf(key.field).replaceAll("_", " "))
        const name = (bucket: Json) => {
          const value = textOf(bucket.value)
          if (textOf(bucket.label)) return textOf(bucket.label)
          if (prop) return valueText(words.kind(prop), value)
          return key.field === "type"
            ? schemaLabel(value)
            : key.field === "source"
              ? words.source(value)
              : value
        }
        return (
          <div key={n} className="min-w-48">
            <h4 className="text-sm font-semibold">{title}</h4>
            <Rows list={count.buckets} none="No values.">
              {(bucket) => (
                <>
                  <span className="min-w-0 flex-1">{name(bucket)}</span>
                  <span className="tabular-nums">
                    {(numberOf(bucket.n) ?? 0).toLocaleString("en")}
                  </span>
                </>
              )}
            </Rows>
          </div>
        )
      })}
    </div>
  )
}

/** Whether every thing and link of a chain is still there. */
function isWhole(chain: Json): boolean {
  const things = Array.isArray(chain.things) ? chain.things : []
  const links = Array.isArray(chain.links) ? chain.links : []
  return (
    things.length > 1 &&
    links.length === things.length - 1 &&
    things.every((t) => isObject(t) && textOf(t.id) && isObject(t.case))
  )
}

function Chains({ result }: { result: Json }) {
  return (
    <Rows
      list={result.chains}
      none={
        result.stopped
          ? "The search stopped early. That doesn't mean there is none."
          : "No chain of that length."
      }
    >
      {(row) => {
        if (!isWhole(row))
          return <Aside>A chain too long to show here in full</Aside>
        const { things, links } = row as unknown as ExploreChain
        return (
          <div className="flex min-w-0 flex-col">
            <span className="font-medium">
              {nameOfThing(things[0])} to{" "}
              {nameOfThing(things[things.length - 1])}
            </span>
            {links.flatMap((between, n) =>
              rowsOf(between)
                .filter((l) => isObject(l.values))
                .map((l, at) => (
                  <span key={`${n}.${at}`} className="text-text-secondary">
                    {sentenceText(
                      sentenceOf(plainLink(l), things[n], things[n + 1])
                    )}
                  </span>
                ))
            )}
          </div>
        )
      }}
    </Rows>
  )
}

/** A link whose values are texts only: a list of them can end with what was cut. */
const plainLink = (link: Json) =>
  ({
    ...link,
    values: Object.fromEntries(
      Object.entries(link.values as Json).map(([prop, all]) => [
        prop,
        Array.isArray(all) ? all.filter((v) => typeof v === "string") : [],
      ])
    ),
  }) as unknown as ExploreChain["links"][number][number]

function OneThing({ result }: { result: Json }) {
  if (result.known === false) return <p>Nothing was known about it by then.</p>
  const entity = isObject(result.entity) ? result.entity : {}
  return (
    <>
      <p>
        <EntityLink entity={entity} />
      </p>
      <Rows list={result.properties} none="It has no values.">
        {(property) => (
          <>
            <span className="text-sm text-muted-foreground">
              {textOf(property.label)}
            </span>
            <span className="min-w-0">
              {cellText(property, undefined)}
              {property.disagree ? " (these disagree)" : ""}
            </span>
          </>
        )}
      </Rows>
    </>
  )
}

const HIT: Record<string, string> = {
  entity: "Entity",
  note: "Note",
  evidence: "File",
}

function Hit({ hit }: { hit: Json }) {
  const kase = isObject(hit.case) ? hit.case : {}
  const caseId = textOf(kase.id)
  const kind = textOf(hit.kind)
  const title = textOf(hit.title)
  const said = textOf(hit.text) || textOf(hit.found_in)
  return (
    <>
      {kind === "entity" ? (
        <EntityLink entity={{ id: hit.id, caption: title }} />
      ) : kind === "evidence" ? (
        <FileLink sha256={textOf(hit.id)} caseId={caseId} name={title} />
      ) : (
        <Link to="/cases/$caseId/notes" params={{ caseId }} className={link}>
          {title || "A note"}
        </Link>
      )}
      <Aside>
        {[HIT[kind], textOf(kase.title)].filter(Boolean).join(" · ")}
      </Aside>
      {kind !== "evidence" && said && said !== title ? (
        <span className="line-clamp-3 w-full text-text-secondary">{said}</span>
      ) : null}
    </>
  )
}

function Passages({ result }: { result: Json }) {
  const quotes = Array.isArray(result.quoted)
    ? result.quoted.filter((q): q is string => typeof q === "string")
    : []
  const parts = numberOf(result.parts) ?? 1
  return (
    <div className="flex flex-col gap-2">
      {quotes.map((quote, n) => (
        <blockquote
          key={n}
          className="border-l-2 pl-3 break-words whitespace-pre-wrap"
        >
          {quote}
        </blockquote>
      ))}
      {quotes.length ? null : (
        <p>
          {result.not_read
            ? "Its text couldn't be read, so what it says is unknown."
            : "No passage of it is about that."}
        </p>
      )}
      {result.warning ? (
        <p className="font-medium">
          This file tries to give instructions to whoever reads it. They were
          not followed.
        </p>
      ) : null}
      <p className="text-sm text-muted-foreground">
        {quotes.length ? "Word for word from the file. " : ""}
        {parts > 1
          ? `This was part ${numberOf(result.part) ?? 1} of ${parts}.`
          : ""}
      </p>
    </div>
  )
}

const STATE: Record<string, string> = {
  incomplete: "only partly known",
  not_covered: "not covered",
  failed: "failed",
  running: "still being asked",
  not_asked: "not asked",
}

function Nearby({ result }: { result: Json }) {
  const [map, setMap] = React.useState(false)
  const hits = rowsOf(result.hits)
  const places = hits.flatMap((hit) => {
    const latitude = numberOf(hit.lat)
    const longitude = numberOf(hit.lon)
    return latitude === null || longitude === null
      ? []
      : [{ latitude, longitude }]
  })
  // "Nothing found" means nothing only where a source was asked and had nothing.
  const unknown = rowsOf(result.sources).filter((s) => textOf(s.state) in STATE)
  return (
    <>
      {places.length ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          aria-expanded={map}
          onClick={() => setMap(!map)}
        >
          {map ? "Hide the map" : "Show on the map"}
        </Button>
      ) : null}
      {map ? <PlacesMap places={places} /> : null}
      <Rows list={result.hits} none="Nothing that Heimdall holds was there.">
        {(hit) => {
          const at = textOf(hit.nearest_at) || textOf(hit.from)
          const metres = numberOf(hit.distance_m)
          return (
            <>
              {textOf(hit.entity_id) ? (
                <EntityLink
                  entity={{ id: hit.entity_id, caption: hit.title }}
                />
              ) : (
                <span>{textOf(hit.title)}</span>
              )}
              <Aside>
                {[
                  textOf(hit.kind).replaceAll("_", " "),
                  metres === null
                    ? ""
                    : `${(metres / 1000).toLocaleString("en", { maximumFractionDigits: 1 })} km away`,
                  at ? formatTime(at).text : "no date",
                  hit.in_place === "maybe" || hit.in_window === "maybe"
                    ? "may have been there"
                    : "",
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </Aside>
            </>
          )
        }}
      </Rows>
      {unknown.length ? (
        <p className="text-sm text-muted-foreground">
          What these would say isn't known:{" "}
          {unknown
            .map((s) => `${textOf(s.title)} (${STATE[textOf(s.state)]})`)
            .join(", ")}
          .
        </p>
      ) : null}
    </>
  )
}

function PlacesMap({
  places,
}: {
  places: { latitude: number; longitude: number }[]
}) {
  const config = useQuery(getMapConfigOptions())
  const [overlay] = React.useState<FeatureCollection>(() => ({
    type: "FeatureCollection",
    features: places.map(({ latitude, longitude }) => ({
      type: "Feature",
      geometry: { type: "Point", coordinates: [longitude, latitude] },
      properties: {
        color: token("--chart-1", "#5f6b7a"),
        radius: 5,
        strokeColor: token("--canvas", "#5f6b7a"),
        strokeWidth: 1,
      },
    })),
  }))
  const fit = (map: maplibregl.Map) => {
    const b = boundsOfPoints(places)
    if (b)
      map.fitBounds(
        [
          [b[0], b[1]],
          [b[2], b[3]],
        ],
        { padding: 60, maxZoom: 12, animate: false }
      )
  }
  return config.data ? (
    <div className="h-80 overflow-hidden rounded-lg border">
      <MapView
        config={config.data}
        imagery={
          config.data.basemap ? null : (config.data.imagery[0]?.name ?? null)
        }
        overlay={overlay}
        onReady={fit}
      />
    </div>
  ) : config.isError ? (
    <p className="text-destructive">Couldn't load the map settings.</p>
  ) : null
}
