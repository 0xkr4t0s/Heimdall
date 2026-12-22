import { describe, expect, it } from "vitest"

import type { StepView } from "@/api/gen/types.gen"
import {
  hitName,
  layerFeatures,
  layerSources,
  LAYERS,
  pickedFrom,
  withResults,
  type LayerId,
} from "./layers"
import type { OverlayColors } from "./model"

const colors = {
  space: "teal",
  hits: "purple",
  sun: "orange",
  street: "slate",
} as OverlayColors
const all = new Set<LayerId>(LAYERS)

let seq = 0
function result(
  tool: string,
  payloads: Record<string, unknown>[],
  over: Record<string, unknown> = {}
): StepView {
  seq += 1
  return {
    id: seq,
    investigation_id: "I1",
    seq,
    kind: "tool_result",
    run_id: null,
    job_id: `J${seq}`,
    ts: "2026-12-22T10:00:00Z",
    payload: {
      call_id: `T${seq}`,
      tool,
      status: "succeeded",
      results: payloads.map((payload) => ({ kind: tool, payload })),
      results_total: payloads.length,
      ...over,
    },
  }
}

const bridge = {
  osm_type: "way",
  osm_id: 7,
  lat: 50,
  lon: 8,
  tags: { man_made: "bridge", name: "Old Bridge" },
  url: "https://www.openstreetmap.org/way/7",
}

describe("layer sources", () => {
  it("takes finished calls of the tools that draw, newest first", () => {
    const sources = layerSources([
      result("geo_overpass", [bridge]),
      result("media_ocr", [{ text: "x" }]),
      result("geo_streetview", [{ found: false }], { status: "failed" }),
      result("geo_overpass", [], { solver: {} }),
      result("geo_suncalc", [{ geojson: { features: [] } }]),
    ])
    expect(sources.map((s) => s.layer)).toEqual(["sun", "hits"])
    expect(sources.every((s) => !s.cut)).toBe(true)
  })

  it("knows when the trail holds only part, and takes the job's results then", () => {
    const [source] = layerSources([
      result("geo_overpass", [bridge], {
        results_total: 3,
        results: [
          { kind: "hit", payload: bridge },
          { kind: "hit", truncated: true, text: "…" },
        ],
      }),
    ])
    expect(source.cut).toBe(true)
    expect(withResults(source, undefined)).toBe(source)
    const row = (id: string) => ({
      id,
      run_id: "R",
      kind: "hit",
      payload: bridge,
      created_at: "",
    })
    const whole = withResults(source, [row("1"), row("2"), row("3")])
    expect(whole.payloads).toHaveLength(3)
    expect(whole.cut).toBe(false)
  })
})

describe("layer features", () => {
  it("draws hits, sun and views in their colours, and only what is switched on", () => {
    const sources = layerSources([
      result("geo_overpass", [bridge, { ...bridge, lat: 999 }]),
      result("geo_suncalc", [
        {
          geojson: {
            features: [
              {
                type: "Feature",
                geometry: {
                  type: "LineString",
                  coordinates: [
                    [0, 0],
                    [1, 1],
                  ],
                },
                properties: { layer: "sun_azimuth" },
              },
            ],
          },
        },
      ]),
      result("geo_streetview", [
        { found: true, actual: { lat: 50, lon: 8, heading: 90 } },
        { found: false, actual: null },
      ]),
      result("geo_streetlevel", [
        {
          lat: 51,
          lon: 9,
          compass_angle: null,
          captured_at: "2024-05-01T10:00:00Z",
          evidence_sha256: "abc",
        },
      ]),
    ])
    const space = { type: "MultiPolygon", coordinates: [] }
    const features = layerFeatures(sources, space, all, colors)
    const drawn = features.map((f) => [
      f.properties?.layer ?? f.properties?.kind,
      f.geometry.type,
    ])
    expect(drawn).toEqual([
      ["space", "MultiPolygon"],
      ["sun", "LineString"],
      ["hits", "Point"],
      ["street", "Point"],
      ["street", "LineString"],
      ["street", "Point"],
    ])
    expect(features[2].properties).toMatchObject({
      color: "purple",
      title: "Old Bridge, bridge",
    })
    expect(
      layerFeatures(sources, space, new Set<LayerId>(["hits"]), colors)
    ).toHaveLength(1)
    // The camera looked east: the sight line runs to a higher longitude on the same latitude.
    const line = features[4].geometry as GeoJSON.LineString
    expect(line.coordinates[1][0]).toBeGreaterThan(8)
    expect(line.coordinates[1][1]).toBeCloseTo(50, 6)
  })

  it("draws the hits of a country-wide search by name, kind and length", () => {
    const hit = {
      rank: 1,
      lat: 49.62,
      lon: 6.13,
      name: "Ligne 10",
      feature: "segment: standard_gauge",
      length_m: 233.7,
      url: "https://www.openstreetmap.org/way/7",
    }
    const sources = layerSources([
      result("geo_overture", [hit, { ...hit, name: null, length_m: null }]),
    ])
    const drawn = layerFeatures(sources, null, all, colors)
    expect(drawn.map((f) => f.properties)).toMatchObject([
      {
        layer: "hits",
        title: "Ligne 10, standard gauge",
        detail: "234 m, Overture Maps",
        url: hit.url,
      },
      { layer: "hits", title: "standard gauge", detail: "Overture Maps" },
    ])
  })

  it("names a hit by its tags, and what was clicked, with https links only", () => {
    expect(hitName({ building: "yes" })).toBe("building")
    expect(hitName({})).toBe("Unnamed object")
    expect(hitName(null)).toBe("Unnamed object")
    expect(pickedFrom([{ kind: "space" }])).toBeNull()
    expect(
      pickedFrom([{ kind: "tool", title: "A", url: "javascript:alert(1)" }])
    ).toEqual({ title: "A", detail: "", url: "", sha256: "" })
  })
})
