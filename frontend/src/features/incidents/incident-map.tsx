import * as React from "react"
import type { FeatureCollection } from "geojson"
import * as maplibregl from "maplibre-gl"

import type { MapConfig } from "@/api/gen/types.gen"
import { circlePolygon } from "@/features/geolocate/model"
import { boundsOfPoints } from "@/features/map/case-map"
import { MapView } from "@/features/map/map-view"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import { groupNear, numbersLabel, type Place } from "./model"
import { fallbackImagery } from "@/features/map/style"

/** Markers nearer than this on screen become one. */
const NEAR_PX = 30

const readColor = () => token("--success", "#1f6b45")

/**
 * The confirmed locations of an incident's media (MV-019), each with its accuracy and the number the
 * item has in the list. Markers are buttons on the page, not drawn by the map, so they need no map
 * fonts and work with a keyboard. One that stands for several items goes through them click by click.
 */
export function IncidentMap({
  config,
  places,
  selected,
  onSelect,
}: {
  config: MapConfig
  places: Place[]
  /** SHA-256 of the selected media item. */
  selected: string | null
  onSelect: (sha256: string) => void
}) {
  const [map, setMap] = React.useState<maplibregl.Map | null>(null)
  const [color, setColor] = React.useState(readColor)
  React.useEffect(() => observeTheme(() => setColor(readColor())), [])

  const overlay = React.useMemo<FeatureCollection>(
    () => ({
      type: "FeatureCollection",
      features: places
        .filter((p) => p.location.accuracy_m !== null)
        .map(({ location }) => ({
          type: "Feature",
          geometry: circlePolygon(
            [location.longitude, location.latitude],
            location.accuracy_m!
          ),
          properties: { color, fillOpacity: 0.12, lineWidth: 1 },
        })),
    }),
    [places, color]
  )

  React.useEffect(() => {
    const b = boundsOfPoints(places.map((p) => p.location))
    if (!map || !b) return
    map.fitBounds(
      [
        [b[0], b[1]],
        [b[2], b[3]],
      ],
      { padding: 70, maxZoom: 15, animate: false }
    )
  }, [map, places])

  React.useEffect(() => {
    const place = places.find((p) => p.sha256 === selected)
    if (!map || !place) return
    const at: [number, number] = [
      place.location.longitude,
      place.location.latitude,
    ]
    if (!map.getBounds().contains(at)) map.easeTo({ center: at })
  }, [map, places, selected])

  React.useEffect(() => {
    if (!map) return
    let markers: maplibregl.Marker[] = []
    const draw = () => {
      // Rebuilding would take the keyboard focus away from the marker that was just pressed.
      const focused = markers.findIndex(
        (m) => m.getElement() === document.activeElement
      )
      markers.forEach((m) => m.remove())
      const points = places.map((p) =>
        map.project([p.location.longitude, p.location.latitude])
      )
      markers = groupNear(points, NEAR_PX).map((group) => {
        const here = group.map((i) => places[i]!)
        const { location } = here[0]!
        return new maplibregl.Marker({
          element: markerElement(here, selected, onSelect),
        })
          .setLngLat([location.longitude, location.latitude])
          .addTo(map)
      })
      if (focused >= 0) markers[focused]?.getElement().focus()
    }
    draw()
    map.on("zoomend", draw)
    return () => {
      map.off("zoomend", draw)
      markers.forEach((m) => m.remove())
    }
  }, [map, places, selected, onSelect])

  return (
    <MapView
      config={config}
      imagery={fallbackImagery(config)}
      overlay={overlay}
      onReady={setMap}
    />
  )
}

function markerElement(
  here: Place[],
  selected: string | null,
  onSelect: (sha256: string) => void
): HTMLElement {
  const items = [...new Map(here.map((p) => [p.sha256, p])).values()]
  const at = items.findIndex((p) => p.sha256 === selected)
  const element = document.createElement("button")
  element.type = "button"
  element.textContent = numbersLabel(items.map((p) => p.number))
  element.title = items.map((p) => `${p.number}. ${p.name}`).join("\n")
  element.setAttribute(
    "aria-label",
    items.map((p) => `${p.number}. ${p.name}`).join(", ")
  )
  element.setAttribute("aria-pressed", String(at >= 0))
  element.className = cn(
    "flex h-7 min-w-7 cursor-pointer items-center justify-center rounded-full border-2 px-1.5 text-sm font-semibold tabular-nums",
    at >= 0
      ? "z-10 border-card bg-primary text-primary-foreground ring-2 ring-primary"
      : "border-card bg-success text-card"
  )
  element.addEventListener("click", (event) => {
    event.stopPropagation()
    onSelect(items[(at + 1) % items.length]!.sha256)
  })
  return element
}
