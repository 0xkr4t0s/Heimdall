import { createExpression } from "@maplibre/maplibre-gl-style-spec"
import { describe, expect, it } from "vitest"

import type { MapConfig } from "@/api/gen/types.gen"
import { imageSpec } from "./marks"
import { buildStyle } from "./style"

const config: MapConfig = { basemap: null, imagery: [], attribution: "" }
const tokens = {
  dark: false,
  canvas: "rgb(250, 250, 250)",
  foreground: "black",
  mutedForeground: "grey",
  border: "grey",
  muted: "white",
  accent: "blue",
  selection: "blue",
}

/** The image name the style works out for a feature. */
function imageName(value: unknown, properties: Record<string, unknown>) {
  const parsed = createExpression(value, "test")
  if (parsed.result !== "success") throw new Error("not an expression")
  return String(
    parsed.value.evaluate({ zoom: 1 }, { type: "Point", properties })
  )
}

describe("map marks", () => {
  const { layers } = buildStyle(config, tokens, { imagery: null, origin: "" })

  it("reads back the image names the style asks for", () => {
    const marks = layers.find((l) => l.id === "overlay-marks")
    const icon = marks?.type === "symbol" ? marks.layout?.["icon-image"] : null
    const color = "rgb(1, 2, 3)"
    expect(
      imageSpec(imageName(icon, { mark: "not_checked", color, selected: true }))
    ).toEqual({
      kind: "mark",
      mark: "not_checked",
      selected: true,
      color,
      back: tokens.canvas,
    })
    expect(
      imageSpec(imageName(icon, { mark: "checked", color }))
    ).toMatchObject({ mark: "checked", selected: false })

    const hatch = layers.find((l) => l.id === "overlay-hatch")
    const pattern =
      hatch?.type === "fill" ? hatch.paint?.["fill-pattern"] : null
    expect(imageSpec(imageName(pattern, { color }))).toEqual({
      kind: "hatch",
      color,
    })

    const movers = layers.find((l) => l.id === "overlay-movers")
    const look =
      movers?.type === "symbol" ? movers.layout?.["icon-image"] : null
    expect(imageSpec(imageName(look, { mover: "aircraft", color }))).toEqual({
      kind: "mover",
      mover: "aircraft",
      color,
      back: tokens.canvas,
    })
    expect(
      imageSpec(imageName(look, { mover: "vessel", color }))
    ).toMatchObject({ kind: "mover", mover: "vessel" })
  })

  it("leaves other images alone", () => {
    expect(imageSpec("airport")).toBeNull()
    expect(imageSpec("mark|unknown|true|red|white")).toBeNull()
    expect(imageSpec("mover|balloon|red|white")).toBeNull()
  })
})
