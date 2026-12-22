import * as React from "react"
import { useInfiniteQuery, useQuery } from "@tanstack/react-query"
import type { FeatureCollection } from "geojson"
import type * as maplibregl from "maplibre-gl"

import { errorMessage } from "@/api/errors"
import { getMapConfigOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { ExploreItem, ExploreSet } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { schemaToken } from "@/features/graph/model"
import { boundsOfPoints } from "@/features/map/case-map"
import { MapView } from "@/features/map/map-view"
import { observeTheme, token } from "@/lib/theme-tokens"
import { entities, MAP_COLUMNS, placeOf, type Place } from "./model"
import { exploreOptions } from "./queries"

const FAMILIES = [1, 2, 3, 4, 5].map((n) => `--chart-${n}`)

function readColors(): Record<string, string> {
  return Object.fromEntries(
    [...FAMILIES, "--success", "--canvas"].map((t) => [t, token(t, "#5f6b7a")])
  )
}

export function placesOverlay(
  places: Place[],
  selected: string | null,
  colors: Record<string, string>
): FeatureCollection {
  return {
    type: "FeatureCollection",
    features: places.map(({ item, latitude, longitude }) => {
      const on = item.id === selected
      return {
        type: "Feature",
        geometry: { type: "Point", coordinates: [longitude, latitude] },
        properties: {
          key: item.id,
          ...(item.marks.includes("checked")
            ? { color: colors["--success"], mark: "checked", selected: on }
            : {
                color: colors[schemaToken(item.schema)],
                radius: on ? 8 : 5,
                strokeColor: colors["--canvas"],
                strokeWidth: on ? 3 : 1,
              }),
        },
      }
    }),
  }
}

// GRAPH-011: the entities of the set that have coordinates of their own. The table has the rest.
export function SetMap({
  set,
  total,
  selected,
  className = "h-[calc(100svh-20rem)] min-h-[24rem]",
  onOpen,
}: {
  /** The set with its coordinates required (`placedSet`). */
  set: ExploreSet
  /** Entities of the whole set, with a place or not. */
  total: number
  selected: string | null
  /** The map's height. */
  className?: string
  onOpen: (item: ExploreItem) => void
}) {
  const config = useQuery(getMapConfigOptions())
  const found = useInfiniteQuery(
    exploreOptions({ set, columns: MAP_COLUMNS, limit: 500 })
  )
  const items = React.useMemo(
    () => found.data?.pages.flatMap((p) => p.items) ?? [],
    [found.data]
  )
  const places = React.useMemo(
    () =>
      items.flatMap((item) => {
        const place = placeOf(item)
        return place ? [place] : []
      }),
    [items]
  )
  const [colors, setColors] = React.useState(readColors)
  React.useEffect(() => observeTheme(() => setColors(readColors())), [])
  const overlay = React.useMemo(
    () => placesOverlay(places, selected, colors),
    [places, selected, colors]
  )
  const map = React.useRef<maplibregl.Map | null>(null)
  const latest = React.useRef(places)
  const fit = React.useCallback(() => {
    const b = boundsOfPoints(latest.current)
    if (b)
      map.current?.fitBounds(
        [
          [b[0], b[1]],
          [b[2], b[3]],
        ],
        { padding: 60, maxZoom: 12, animate: false }
      )
  }, [])
  React.useEffect(() => {
    latest.current = places
    fit()
  }, [places, fit])

  if (found.isError)
    return <p className="p-4 text-destructive">{errorMessage(found.error)}</p>
  const placed = found.data?.pages[0]?.total ?? 0
  const unclear = items.length - places.length
  return (
    <div className="flex flex-col">
      <p
        role="status"
        className="border-b px-4 py-2.5 text-sm text-text-secondary"
      >
        {found.isPending
          ? "Reading coordinates…"
          : placed === 0
            ? "None of these have coordinates of their own. Follow their links to the places they are linked to."
            : `${places.length.toLocaleString("en")} on the map. ${entities(total - placed)} of ${total.toLocaleString("en")} without coordinates.`}
        {unclear > 0
          ? ` ${entities(unclear)} with several positions or an unreadable one, not drawn.`
          : ""}
        {found.hasNextPage ? (
          <Button
            variant="outline"
            size="xs"
            className="ml-2"
            disabled={found.isFetchingNextPage}
            onClick={() => void found.fetchNextPage()}
          >
            Load more
          </Button>
        ) : null}
      </p>
      <div className={className}>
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
              fit()
            }}
            onMapClick={(click) => {
              const key = click.features[0]?.key
              const place = places.find((p) => p.item.id === key)
              if (place) onOpen(place.item)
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
    </div>
  )
}
