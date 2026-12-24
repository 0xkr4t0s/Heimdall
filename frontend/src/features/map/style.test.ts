import { describe, expect, it } from "vitest"

import type { MapConfig } from "@/api/gen/types.gen"
import {
  BASEMAP_SOURCE,
  buildStyle,
  fallbackImagery,
  initialView,
  PICTURE_SOURCE,
  type MapPicture,
  type MapTokens,
} from "./style"

const tokens: MapTokens = {
  dark: true,
  canvas: "rgb(10, 12, 14)",
  foreground: "rgb(230, 230, 230)",
  mutedForeground: "rgb(150, 150, 150)",
  border: "rgb(60, 60, 60)",
  muted: "rgb(30, 30, 30)",
  accent: "rgb(61, 102, 214)",
  selection: "rgb(61, 102, 214)",
}
const ORIGIN = "https://heimdall.example.ts.net"

const basemap: NonNullable<MapConfig["basemap"]> = {
  url: "/api/map/basemap.pmtiles",
  min_zoom: 0,
  max_zoom: 15,
  bounds: [-180, -85, 180, 85],
  center: [13.4, 52.5, 10],
  detail_bbox: [13.3, 52.45, 13.5, 52.55],
  build: "20261217.pmtiles",
  fetched_at: "2026-12-18T09:00:00+00:00",
  glyphs: "/api/map/fonts/{fontstack}/{range}.pbf",
  sprite: "/api/map/sprites/",
  sprites: ["dark", "light"],
}
const sat = {
  name: "sat",
  title: "Satellite",
  attribution: "Example imagery",
  min_zoom: 0,
  max_zoom: 19,
  tiles: "/api/map/tiles/sat/{z}/{x}/{y}",
}
const config: MapConfig = {
  basemap,
  imagery: [sat],
  attribution: "© OpenStreetMap contributors · Protomaps",
}

const streamed: MapConfig = {
  ...config,
  stream: {
    tiles: "/api/map/streets/{z}/{x}/{y}",
    max_zoom: 15,
    state: "ready",
    detail: null,
  },
}

describe("a streamed map (GEO-003)", () => {
  it("reads streets and covered pictures through the protocol that waits", () => {
    const covered = { ...sat, covered: true }
    const style = buildStyle({ ...streamed, imagery: [covered] }, tokens, {
      imagery: "sat",
      origin: ORIGIN,
    })
    expect(style.sources[BASEMAP_SOURCE]).toMatchObject({
      type: "vector",
      tiles: [`area://${ORIGIN}/api/map/streets/{z}/{x}/{y}`],
      maxzoom: 15,
    })
    const tiles = [`area://${ORIGIN}/api/map/tiles/sat/{z}/{x}/{y}`]
    // Nothing is asked for between the world picture and the areas with decoys.
    expect(style.sources["imagery-sat-far"]).toMatchObject({
      tiles,
      maxzoom: 4,
    })
    expect(style.sources["imagery-sat"]).toMatchObject({ tiles, minzoom: 7 })
    const ids = style.layers.map((l) => l.id)
    expect(ids.indexOf("imagery-sat-far")).toBeLessThan(
      ids.indexOf("imagery-sat")
    )
  })

  it("never falls back to satellite while the world map installs", () => {
    expect(fallbackImagery({ ...streamed, basemap: null })).toBeNull()
    expect(fallbackImagery({ ...config, basemap: null })).toBe("sat")
  })
})

describe("buildStyle", () => {
  it("lays a picture from the API over the imagery and under the labels (GEO-027)", () => {
    const corners: MapPicture["corners"] = [
      [13, 53],
      [14, 53],
      [14, 52],
      [13, 52],
    ]
    const style = buildStyle(config, tokens, {
      imagery: "sat",
      origin: ORIGIN,
      picture: { url: "/api/evidence/ab/content?case_id=1", corners },
    })
    expect(style.sources[PICTURE_SOURCE]).toEqual({
      type: "image",
      url: `${ORIGIN}/api/evidence/ab/content?case_id=1`,
      coordinates: corners,
    })
    const ids = style.layers.map((l) => l.id)
    const at = ids.indexOf(PICTURE_SOURCE)
    expect(ids[at - 1]).toBe("imagery-sat")
    expect(style.layers[at + 1].type).toBe("symbol")
    const bare = buildStyle(config, tokens, { imagery: null, origin: ORIGIN })
    expect(bare.sources[PICTURE_SOURCE]).toBeUndefined()
  })

  it("points every resource at the API, never a third party (12 §10)", () => {
    const style = buildStyle(config, tokens, { imagery: "sat", origin: ORIGIN })
    const urls = [
      style.glyphs,
      style.sprite,
      ...Object.values(style.sources).flatMap((s) =>
        "url" in s && s.url ? [s.url] : "tiles" in s && s.tiles ? s.tiles : []
      ),
    ].map(String)
    expect(urls).toEqual([
      `${ORIGIN}/api/map/fonts/{fontstack}/{range}.pbf`,
      `${ORIGIN}/api/map/sprites/dark`,
      `pmtiles://${ORIGIN}/api/map/basemap.pmtiles`,
      `${ORIGIN}/api/map/tiles/sat/{z}/{x}/{y}`,
    ])
  })

  it("takes surface and label colours from the theme", () => {
    const style = buildStyle(config, tokens, { imagery: null, origin: ORIGIN })
    const bg = style.layers.find((l) => l.id === "background")
    expect(bg?.type === "background" && bg.paint?.["background-color"]).toBe(
      tokens.canvas
    )
    expect(
      style.layers.some((l) => "source" in l && l.source === BASEMAP_SOURCE)
    ).toBe(true)
    expect(style.sources["imagery-sat"]).toBeUndefined()
    const light = buildStyle(
      config,
      { ...tokens, dark: false },
      { imagery: null, origin: ORIGIN }
    )
    expect(light.sprite).toBe(`${ORIGIN}/api/map/sprites/light`)
  })

  it("puts imagery above the basemap and below its labels", () => {
    const style = buildStyle(config, tokens, { imagery: "sat", origin: ORIGIN })
    const ids = style.layers.map((l) => l.id)
    const raster = ids.indexOf("imagery-sat")
    const firstLabel = style.layers.findIndex((l) => l.type === "symbol")
    expect(raster).toBeGreaterThan(0)
    expect(raster).toBeLessThan(firstLabel)
  })

  it("drops labels without fonts and works with imagery alone", () => {
    const noFonts = buildStyle(
      {
        ...config,
        basemap: { ...basemap, glyphs: null, sprite: null, sprites: [] },
      },
      tokens,
      { imagery: null, origin: ORIGIN }
    )
    // The state marks and what moves are images, so they stay, without names beside them.
    expect(
      noFonts.layers.filter((l) => l.type === "symbol").map((l) => l.id)
    ).toEqual(["overlay-movers", "overlay-marks"])
    const names = ({ layers }: typeof noFonts) => {
      const movers = layers.find((l) => l.id === "overlay-movers")
      return movers?.type === "symbol" && "text-field" in movers.layout!
    }
    expect(names(noFonts)).toBe(false)
    expect(
      names(buildStyle(config, tokens, { imagery: null, origin: ORIGIN }))
    ).toBe(true)
    expect(noFonts.glyphs).toBeUndefined()

    const imageryOnly = buildStyle(
      { ...config, basemap: null, attribution: "" },
      tokens,
      {
        imagery: "sat",
        origin: ORIGIN,
      }
    )
    expect(imageryOnly.sources[BASEMAP_SOURCE]).toBeUndefined()
    expect(imageryOnly.layers.map((l) => l.id)).toEqual([
      "background",
      "imagery-sat",
      "overlay-areas",
      "overlay-hatch",
      "overlay-lines",
      "overlay-lines-dashed",
      "overlay-points",
      "overlay-movers",
      "overlay-marks",
    ])
  })
})

describe("initialView", () => {
  it("opens on the detail area, else the archive centre, else the world", () => {
    expect(initialView(config)).toEqual({ center: [13.4, 52.5], zoom: 10 })
    expect(
      initialView({
        ...config,
        basemap: { ...basemap, detail_bbox: null, center: [0, 0, 2] },
      })
    ).toEqual({
      center: [0, 0],
      zoom: 2,
    })
    expect(
      initialView({ basemap: null, imagery: [], attribution: "" }).zoom
    ).toBe(1.5)
  })
})
