import * as React from "react"
import type { FeatureCollection } from "geojson"
import * as maplibregl from "maplibre-gl"
import type { GeoJSONSource } from "maplibre-gl"
import workerUrl from "maplibre-gl/dist/maplibre-gl-worker.mjs?url"
import "maplibre-gl/dist/maplibre-gl.css"
import { Protocol } from "pmtiles"

import type { MapConfig } from "@/api/gen/types.gen"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import { AREA_PROTOCOL, areaStatus, loadArea } from "./area-protocol"
import { drawImage, IMAGE_SCALE } from "./marks"
import {
  buildStyle,
  initialView,
  OVERLAY_LAYERS,
  OVERLAY_SOURCE,
  type MapPicture,
  type MapTokens,
} from "./style"

// The shared map canvas (docs/13-geolocation.md §8, MG.4). MapLibre GL draws the local Protomaps
// basemap from the API, optionally with a cached imagery source under the labels, and an overlay of
// GeoJSON points and areas that features (geolocation candidates, evidence GPS) pass in. The worker
// script is bundled and served by the API (no blob: workers, so the CSP stays strict).

let setUp = false
function setUpMapLibre() {
  if (setUp) return
  setUp = true
  maplibregl.setWorkerUrl(workerUrl)
  maplibregl.addProtocol("pmtiles", new Protocol().tile)
  maplibregl.addProtocol(AREA_PROTOCOL, loadArea)
}

export function readMapTokens(): MapTokens {
  return {
    dark: document.documentElement.classList.contains("dark"),
    canvas: token("--canvas", "#fcfcfc"),
    foreground: token("--foreground", "#1f2933"),
    mutedForeground: token("--muted-foreground", "#5f6b7a"),
    border: token("--border", "#d5dbe1"),
    muted: token("--muted", "#f4f6f8"),
    accent: token("--chart-1", "#3d66d6"),
    selection: token("--selection", "#3d66d6"),
  }
}

export type MapViewProps = {
  config: MapConfig
  /** Imagery source name to show, or null for the vector basemap alone. */
  imagery?: string | null
  /** Points and polygons drawn above the map; a feature's `color` property overrides the default. */
  overlay?: FeatureCollection
  /** A picture laid on the map under the labels and the overlay, such as a heat layer. */
  picture?: MapPicture | null
  onReady?: (map: maplibregl.Map) => void
  /** A click on the map: where, and the properties of the overlay features under it (topmost first). */
  onMapClick?: (click: MapClick) => void
  /** What the map shows, once it is ready and after each move: west, south, east, north. */
  onViewChange?: (bounds: ViewBounds) => void
  /** CSS cursor over the map, e.g. "crosshair" while a tool is placing points. */
  cursor?: string
  className?: string
}

export type ViewBounds = [number, number, number, number]

export type MapClick = {
  lng: number
  lat: number
  features: Record<string, unknown>[]
}

const EMPTY: FeatureCollection = { type: "FeatureCollection", features: [] }

export function MapView({
  config,
  imagery = null,
  overlay = EMPTY,
  picture = null,
  onReady,
  onMapClick,
  onViewChange,
  cursor,
  className,
}: MapViewProps) {
  const container = React.useRef<HTMLDivElement>(null)
  const map = React.useRef<maplibregl.Map | null>(null)
  const latest = React.useRef({
    config,
    imagery,
    overlay,
    picture,
    onReady,
    onMapClick,
    onViewChange,
  })
  React.useEffect(() => {
    latest.current = {
      config,
      imagery,
      overlay,
      picture,
      onReady,
      onMapClick,
      onViewChange,
    }
  })

  const applyOverlay = React.useCallback(() => {
    const source = map.current?.getSource<GeoJSONSource>(OVERLAY_SOURCE)
    source?.setData(latest.current.overlay)
  }, [])

  const restyle = React.useCallback(() => {
    const m = map.current
    if (!m) return
    const { config: c, imagery: i, picture: p } = latest.current
    m.setStyle(
      buildStyle(c, readMapTokens(), {
        imagery: i,
        origin: location.origin,
        picture: p,
      })
    )
    m.once("style.load", applyOverlay)
  }, [applyOverlay])

  React.useEffect(() => {
    if (!container.current) return
    setUpMapLibre()
    const { config: c, imagery: i, picture: p } = latest.current
    const view = initialView(c)
    const instance = new maplibregl.Map({
      container: container.current,
      style: buildStyle(c, readMapTokens(), {
        imagery: i,
        origin: location.origin,
        picture: p,
      }),
      center: view.center,
      zoom: view.zoom,
      attributionControl: { compact: true },
      // Fonts the browser already has for CJK, so the glyph files stay small.
      localIdeographFontFamily: "sans-serif",
    })
    instance.addControl(
      new maplibregl.NavigationControl({ visualizePitch: false }),
      "top-right"
    )
    instance.addControl(
      new maplibregl.ScaleControl({ unit: "metric" }),
      "bottom-left"
    )
    instance.once("style.load", applyOverlay)
    const viewChanged = () => {
      const b = instance.getBounds()
      latest.current.onViewChange?.([
        b.getWest(),
        b.getSouth(),
        b.getEast(),
        b.getNorth(),
      ])
    }
    instance.once("load", () => {
      latest.current.onReady?.(instance)
      viewChanged()
    })
    instance.on("moveend", viewChanged)
    // The state marks are drawn when a feature first asks for one; a restyle asks again.
    instance.setMissingStyleImageResolver((id) => {
      const image = instance.hasImage(id) ? null : drawImage(id)
      if (image) instance.addImage(id, image, { pixelRatio: IMAGE_SCALE })
    })
    instance.on("click", (e) => {
      const handler = latest.current.onMapClick
      if (!handler) return
      const layers = OVERLAY_LAYERS.filter((id) => instance.getLayer(id))
      const hits = instance.queryRenderedFeatures(e.point, { layers })
      handler({
        lng: e.lngLat.lng,
        lat: e.lngLat.lat,
        features: hits.map((f) => f.properties ?? {}),
      })
    })
    map.current = instance
    const unobserve = observeTheme(restyle)
    const resized = new ResizeObserver(() => instance.resize())
    resized.observe(container.current)
    return () => {
      unobserve()
      resized.disconnect()
      instance.remove()
      map.current = null
    }
  }, [applyOverlay, restyle])

  // A new config, imagery choice or picture restyles; the first render already built the style.
  const pictureUrl = picture?.url
  const styled = React.useRef({ config, imagery, pictureUrl })
  React.useEffect(() => {
    if (
      styled.current.config === config &&
      styled.current.imagery === imagery &&
      styled.current.pictureUrl === pictureUrl
    )
      return
    styled.current = { config, imagery, pictureUrl }
    restyle()
  }, [config, imagery, pictureUrl, restyle])

  React.useEffect(() => {
    applyOverlay()
  }, [overlay, applyOverlay])

  React.useEffect(() => {
    const canvas = map.current?.getCanvas()
    if (canvas) canvas.style.cursor = cursor ?? ""
  }, [cursor])

  return (
    <div className={cn("relative h-full w-full", className)}>
      <div
        ref={container}
        role="region"
        aria-label="Map"
        className="relative h-full w-full bg-canvas"
      />
      <AreaNote />
    </div>
  )
}

/** Says that an area is still coming, or why it isn't. */
function AreaNote() {
  const { waiting, problem } = React.useSyncExternalStore(
    areaStatus.subscribe,
    areaStatus.get
  )
  const text = waiting
    ? "Loading this area…"
    : problem
      ? `Couldn't load this area: ${problem}`
      : null
  return (
    <p
      role="status"
      className={cn(
        "pointer-events-none absolute top-3 left-1/2 max-w-[80%] -translate-x-1/2 rounded-md border bg-card/95 px-3 py-1.5 text-xs text-muted-foreground",
        text ? undefined : "sr-only"
      )}
    >
      {text}
    </p>
  )
}
