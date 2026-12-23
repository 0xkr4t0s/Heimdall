import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { ArrowDownIcon, ArrowUpIcon, FileIcon, LinkIcon } from "lucide-react"
import type * as maplibregl from "maplibre-gl"

import { getMapConfigOptions } from "@/api/gen/@tanstack/react-query.gen"
import type {
  DossierChainLink,
  DossierChainNow,
  DossierEntityNow,
  DossierEvidenceNow,
  DossierLiveBlock,
  DossierMapNow,
  DossierNamed,
  DossierSetNow,
  DossierTimelineNow,
  DossierValue,
} from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { schemaToken } from "@/features/graph/model"
import { MapView, type ViewBounds } from "@/features/map/map-view"
import { Axis, MediaRow, ROW } from "@/features/timeline/media-row"
import { domainOf } from "@/features/timeline/model"
import { formatBytes, shortHash } from "@/lib/format"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import { viewOf } from "./model"
import { Sources } from "./sources"

// What a block shows now. Everything here is the API's answer; nothing of it is kept in the dossier.

const number = (n: number) => n.toLocaleString("en")

function Name({ caseId, is }: { caseId: string; is: DossierNamed }) {
  return (
    <Link
      to="/cases/$caseId/graph"
      params={{ caseId }}
      search={{ root: is.id }}
      className="font-medium break-words text-accent-foreground hover:underline"
    >
      <bdi>{is.caption || "(no name)"}</bdi>
    </Link>
  )
}

function Value({ caseId, value }: { caseId: string; value: DossierValue }) {
  return value.entity ? (
    <Name caseId={caseId} is={value.entity} />
  ) : (
    <span dir="auto" className="break-words">
      {value.text}
    </span>
  )
}

/** Says so when a block doesn't list all there is. */
function Rest({ listed, total }: { listed: number; total: number }) {
  return total > listed ? (
    <p className="text-sm text-muted-foreground">
      {number(listed)} of {number(total)} are shown.
    </p>
  ) : null
}

function EntityView({
  caseId,
  now,
}: {
  caseId: string
  now: DossierEntityNow
}) {
  const place = now.location
  return (
    <div className="flex flex-col gap-2.5">
      <p>
        <Name caseId={caseId} is={now} />{" "}
        <span className="text-sm text-muted-foreground">{now.kind}</span>
      </p>
      {place ? (
        <p className="text-sm text-text-secondary">
          A location you confirmed. The export brings{" "}
          {place.bundles.length === 1
            ? "its verification bundle"
            : `its ${place.bundles.length} verification bundles`}{" "}
          and the pictures you compared.
        </p>
      ) : null}
      {now.props.length === 0 ? (
        <p className="text-muted-foreground">
          The case has no values of what is chosen here.
        </p>
      ) : (
        <dl className="grid grid-cols-[minmax(0,1fr)_minmax(0,3fr)] gap-x-4 gap-y-2">
          {now.props.map((prop) => (
            <div key={prop.name} className="contents">
              <dt className="text-muted-foreground">{prop.label}</dt>
              <dd className="flex min-w-0 flex-col gap-1">
                {prop.values.map((value) => (
                  <div key={value.text}>
                    <Value caseId={caseId} value={value} />
                    <Sources caseId={caseId} sources={value.sources} />
                  </div>
                ))}
              </dd>
            </div>
          ))}
        </dl>
      )}
    </div>
  )
}

function SetView({ caseId, now }: { caseId: string; now: DossierSetNow }) {
  if (now.rows.length === 0)
    return <p className="text-muted-foreground">Nothing in the case fits.</p>
  return (
    <div className="flex flex-col gap-2">
      <div className="overflow-x-auto">
        <table className="w-full text-left">
          <thead className="border-b text-sm text-muted-foreground">
            <tr>
              <th className="py-1.5 pr-4 font-normal">Name</th>
              <th className="py-1.5 pr-4 font-normal">Type</th>
              {now.columns.map((c) => (
                <th key={c.name} className="py-1.5 pr-4 font-normal">
                  {c.label}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {now.rows.map((row) => (
              <tr key={row.id} className="border-b align-top last:border-b-0">
                <td className="py-1.5 pr-4">
                  <Name caseId={caseId} is={row} />
                </td>
                <td className="py-1.5 pr-4 text-text-secondary">{row.kind}</td>
                {now.columns.map((c) => (
                  <td key={c.name} className="py-1.5 pr-4">
                    {row.props
                      .filter((p) => p.name === c.name)
                      .flatMap((p) => p.values)
                      .map((value) => (
                        <div key={value.text} className="mb-0.5">
                          <Value caseId={caseId} value={value} />
                          <Sources caseId={caseId} sources={value.sources} />
                        </div>
                      ))}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <Rest listed={now.rows.length} total={now.total} />
    </div>
  )
}

function linkWords(link: DossierChainLink) {
  const label = link.label || "linked"
  return link.values.length ? `same ${label}: ${link.values.join(", ")}` : label
}

function ChainView({ caseId, now }: { caseId: string; now: DossierChainNow }) {
  const found = now.chains.length
  return (
    <div className="flex flex-col gap-3">
      {now.both > 0 ? (
        <p>
          At both ends:{" "}
          {now.in_both.map((thing, n) => (
            <React.Fragment key={thing.id}>
              {n > 0 ? ", " : null}
              <Name caseId={caseId} is={thing} />
            </React.Fragment>
          ))}
          {now.both > now.in_both.length
            ? ` and ${number(now.both - now.in_both.length)} more`
            : null}
        </p>
      ) : null}
      {now.chains.map((chain) => (
        <ol
          key={chain.things.map((t) => t.id).join(">")}
          aria-label={`${chain.things[0]?.caption} to ${chain.things.at(-1)?.caption}`}
          className="flex flex-col gap-1 rounded-lg border px-4 py-3"
        >
          {chain.things.map((thing, n) => (
            <li key={thing.id} className="flex flex-col gap-1">
              <span>
                <Name caseId={caseId} is={thing} />{" "}
                <span className="text-sm text-muted-foreground">
                  {thing.kind}
                </span>
              </span>
              {(chain.links[n] ?? []).map((link, i) => (
                <ChainStep key={i} caseId={caseId} link={link} />
              ))}
            </li>
          ))}
        </ol>
      ))}
      {found === 0 ? (
        <p className="text-muted-foreground">
          {now.searched === 0
            ? "The search was cut short before it found anything."
            : `No chain of up to ${now.searched} ${now.searched === 1 ? "link" : "links"} connects them in this case.`}
        </p>
      ) : now.total > found || now.more ? (
        <p className="text-sm text-muted-foreground">
          {number(found)} of {now.more ? "at least " : ""}
          {number(now.total)} chains are shown.
        </p>
      ) : null}
      {now.cut_short && now.searched > 0 ? (
        <p className="text-sm text-muted-foreground">
          The search was cut short, so there can be more.
        </p>
      ) : null}
    </div>
  )
}

function ChainStep({
  caseId,
  link,
}: {
  caseId: string
  link: DossierChainLink
}) {
  const [Icon, way] =
    link.forward === null
      ? [LinkIcon, null]
      : link.forward
        ? [ArrowDownIcon, "to the next"]
        : [ArrowUpIcon, "from the next"]
  return (
    <div className="ml-1.5 flex gap-2 border-l-2 py-0.5 pl-3">
      <Icon
        aria-hidden="true"
        className="mt-0.5 size-3.5 shrink-0 text-muted-foreground"
      />
      <div className="min-w-0">
        <span dir="auto" className="break-words">
          {linkWords(link)}
        </span>
        {way ? <span className="sr-only"> ({way})</span> : null}
        {link.props.map((prop) => (
          <div key={prop.name} className="text-sm text-text-secondary">
            {prop.label}: {prop.values.map((v) => v.text).join(", ")}
          </div>
        ))}
        <Sources caseId={caseId} sources={link.sources} />
      </div>
    </div>
  )
}

const FAMILIES = [1, 2, 3, 4, 5].map((n) => `--chart-${n}`)
const readColors = (): Record<string, string> =>
  Object.fromEntries(
    [...FAMILIES, "--canvas"].map((t) => [t, token(t, "#5f6b7a")])
  )

function MapBlock({
  caseId,
  now,
  onViewChange,
}: {
  caseId: string
  now: DossierMapNow
  /** Shows only this part from now on, or all of it again. */
  onViewChange?: (view: ViewBounds | null) => void
}) {
  const config = useQuery(getMapConfigOptions())
  const [colors, setColors] = React.useState(readColors)
  React.useEffect(() => observeTheme(() => setColors(readColors())), [])
  const overlay = React.useMemo(
    () => ({
      type: "FeatureCollection" as const,
      features: now.places.map((p) => ({
        type: "Feature" as const,
        geometry: {
          type: "Point" as const,
          coordinates: [p.longitude, p.latitude],
        },
        properties: {
          key: p.id,
          color: colors[schemaToken(p.schema)],
          radius: 6,
          strokeColor: colors["--canvas"],
          strokeWidth: 1.5,
        },
      })),
    }),
    [now.places, colors]
  )
  const map = React.useRef<maplibregl.Map | null>(null)
  const seen = React.useRef<ViewBounds | null>(null)
  const { places, view } = now
  const fit = React.useCallback(() => {
    if (view) {
      const [west, south, east, north] = view
      map.current?.fitBounds(
        // Past the date line the east edge is further on, not back round the world.
        [
          [west, south],
          [west < east ? east : east + 360, north],
        ],
        { padding: 0, animate: false }
      )
    } else if (places.length > 0) {
      const lon = places.map((p) => p.longitude)
      const lat = places.map((p) => p.latitude)
      map.current?.fitBounds(
        [
          [Math.min(...lon), Math.min(...lat)],
          [Math.max(...lon), Math.max(...lat)],
        ],
        { padding: 50, maxZoom: 13, animate: false }
      )
    }
  }, [places, view])
  React.useEffect(fit, [fit])

  return (
    <div className="flex flex-col gap-2.5">
      <div className="h-80 overflow-hidden rounded-lg border">
        {config.data ? (
          <MapView
            config={config.data}
            imagery={
              config.data.basemap
                ? null
                : (config.data.imagery[0]?.name ?? null)
            }
            overlay={overlay}
            onReady={(m) => {
              map.current = m
              // The page scrolls past the map; the buttons and a pinch zoom it.
              m.scrollZoom.disable()
              fit()
            }}
            onViewChange={(bounds) => {
              seen.current = bounds
            }}
          />
        ) : config.isError ? (
          <p className="p-4 text-destructive">
            Couldn't load the map settings.
          </p>
        ) : (
          <Skeleton className="size-full rounded-none" />
        )}
      </div>
      {onViewChange ? (
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              const next = seen.current && viewOf(seen.current)
              if (next) onViewChange(next)
            }}
          >
            Show only this part
          </Button>
          {view ? (
            <Button
              variant="ghost"
              size="sm"
              onClick={() => onViewChange(null)}
            >
              Show all places
            </Button>
          ) : null}
          <span className="text-sm text-muted-foreground">
            {view
              ? "Places outside this part are not shown and don't go into an export."
              : "An export draws the places on outlines, without streets."}
          </span>
        </div>
      ) : null}
      {places.length === 0 ? (
        <p className="text-muted-foreground">
          Nothing in the case has coordinates here.
        </p>
      ) : (
        <ul aria-label="Places" className="flex flex-col divide-y">
          {places.map((p) => (
            <li
              key={p.id}
              className="flex flex-wrap items-baseline gap-x-4 gap-y-0.5 py-1.5"
            >
              <span className="min-w-0 flex-1">
                <Name caseId={caseId} is={p} />{" "}
                <span className="text-sm text-muted-foreground">{p.kind}</span>
              </span>
              <span className="tabular-nums">
                {p.latitude}, {p.longitude}
                {p.accuracy_m === null ? "" : ` ± ${p.accuracy_m} m`}
              </span>
              <Sources caseId={caseId} sources={p.sources} />
            </li>
          ))}
        </ul>
      )}
      <Rest listed={places.length} total={now.total} />
    </div>
  )
}

function EvidenceView({
  caseId,
  now,
}: {
  caseId: string
  now: DossierEvidenceNow
}) {
  const name = now.name || shortHash(now.sha256)
  const content = `/api/evidence/${now.sha256}/content?case_id=${encodeURIComponent(caseId)}`
  return (
    <figure className="flex flex-col gap-2">
      {now.mime.startsWith("image/") ? (
        <img
          src={content}
          alt={name}
          className="max-h-[28rem] w-full rounded-lg bg-media object-contain"
        />
      ) : null}
      <figcaption className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-sm text-text-secondary">
        {now.mime.startsWith("image/") ? null : (
          <FileIcon aria-hidden="true" className="size-4" />
        )}
        <EvidenceLink
          caseId={caseId}
          sha256={now.sha256}
          className="font-medium break-all text-accent-foreground hover:underline"
        >
          {name}
        </EvidenceLink>
        <span>
          {now.mime}, {formatBytes(now.size)}
        </span>
        <span>
          saved <Time value={now.captured_at} />
        </span>
        {now.source_url ? (
          <span className="break-all">from {now.source_url}</span>
        ) : null}
      </figcaption>
    </figure>
  )
}

function TimelineView({
  caseId,
  now,
}: {
  caseId: string
  now: DossierTimelineNow
}) {
  const [open, setOpen] = React.useState<ReadonlySet<string>>(new Set())
  if (now.items.length === 0)
    return (
      <p className="text-muted-foreground">
        The case has no images or videos yet.
      </p>
    )
  const domain = domainOf(now.items)
  return (
    <div className="flex flex-col gap-2">
      <div className="rounded-lg border">
        {domain ? (
          <div className={cn(ROW, "items-end border-b px-5 py-2")}>
            <span />
            <Axis domain={domain} />
          </div>
        ) : null}
        <ul aria-label="Media by time">
          {now.items.map((item) => (
            <MediaRow
              key={item.sha256}
              caseId={caseId}
              item={item}
              domain={domain}
              open={open.has(item.sha256)}
              onToggle={() => {
                const next = new Set(open)
                if (!next.delete(item.sha256)) next.add(item.sha256)
                setOpen(next)
              }}
            />
          ))}
        </ul>
      </div>
      <Rest listed={now.items.length} total={now.total} />
    </div>
  )
}

export function LiveView({
  caseId,
  live,
  onViewChange,
}: {
  caseId: string
  live: DossierLiveBlock
  onViewChange?: (view: ViewBounds | null) => void
}) {
  // Why there is nothing stands above it.
  if (!live.now) return null
  switch (live.kind) {
    case "entity":
      return <EntityView caseId={caseId} now={live.now} />
    case "set":
      return <SetView caseId={caseId} now={live.now} />
    case "chain":
      return <ChainView caseId={caseId} now={live.now} />
    case "map":
      return (
        <MapBlock caseId={caseId} now={live.now} onViewChange={onViewChange} />
      )
    case "evidence":
      return <EvidenceView caseId={caseId} now={live.now} />
    case "timeline":
      return <TimelineView caseId={caseId} now={live.now} />
  }
}
