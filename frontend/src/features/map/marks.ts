import type { MarkState } from "@/components/state-mark"

// The state marks (components/state-mark.tsx) as map images. A circle layer can't draw a dashed or
// struck-through point, so a feature with a `mark` property is an icon, and one with `hatch` is
// filled with lines. One with `mover` is a thing that moves, pointing north until the map turns it.
// The style names an image by what it looks like; the map asks for one it doesn't have, and it is
// drawn then (map-view.tsx).

export type MapMark = Exclude<MarkState, "needs_you">

/** Drawn at twice the size, for sharp marks on dense screens. */
export const IMAGE_SCALE = 2

const SEP = "|"

/** The expression parts of an image's name; `spec` reads the same order back. */
export const MARK_PREFIX = `mark${SEP}`
export const HATCH_PREFIX = `hatch${SEP}`
export const MOVER_PREFIX = `mover${SEP}`
export const NAME_SEP = SEP

export type ImageSpec =
  | {
      kind: "mark"
      mark: MapMark
      selected: boolean
      color: string
      back: string
    }
  | { kind: "hatch"; color: string }
  | { kind: "mover"; mover: MapMover; color: string; back: string }

/** What moves, by its look; `unknown` is one without a heading. */
export type MapMover = "aircraft" | "vessel" | "unknown"

const MARKS: readonly string[] = ["not_checked", "checked", "ruled_out"]
const MOVERS: readonly string[] = ["aircraft", "vessel", "unknown"]

/** What an image's name asks for; null when the name isn't one of ours. */
export function imageSpec(name: string): ImageSpec | null {
  const parts = name.split(SEP)
  if (parts[0] === "hatch" && parts.length === 2)
    return { kind: "hatch", color: parts[1] }
  if (parts[0] === "mover" && parts.length === 4 && MOVERS.includes(parts[1]))
    return {
      kind: "mover",
      mover: parts[1] as MapMover,
      color: parts[2],
      back: parts[3],
    }
  if (parts[0] === "mark" && parts.length === 5 && MARKS.includes(parts[1]))
    return {
      kind: "mark",
      mark: parts[1] as MapMark,
      selected: parts[2] === "true",
      color: parts[3],
      back: parts[4],
    }
  return null
}

/** Draws an image by its name; null when the name isn't ours or there is no canvas. */
export function drawImage(name: string): ImageData | null {
  const spec = imageSpec(name)
  if (!spec) return null
  const size =
    spec.kind === "hatch"
      ? 10
      : spec.kind === "mover"
        ? 22
        : spec.selected
          ? 26
          : 20
  const canvas = document.createElement("canvas")
  canvas.width = canvas.height = size * IMAGE_SCALE
  const c = canvas.getContext("2d")
  if (!c) return null
  c.scale(IMAGE_SCALE, IMAGE_SCALE)
  if (spec.kind === "hatch") hatch(c, size, spec.color)
  else if (spec.kind === "mover") mover(c, size, spec)
  else mark(c, size, spec)
  return c.getImageData(0, 0, canvas.width, canvas.height)
}

function hatch(c: CanvasRenderingContext2D, size: number, color: string) {
  c.strokeStyle = color
  c.lineWidth = 1.5
  // Three lines, so that the corners join up where the pattern repeats.
  for (const shift of [-size, 0, size]) {
    c.beginPath()
    c.moveTo(shift - 1, size + 1)
    c.lineTo(shift + size + 1, -1)
    c.stroke()
  }
}

/** Half an aircraft from above, nose to tail, in shares of its length; the other half mirrors it. */
const AIRCRAFT: [number, number][] = [
  [0, -0.5],
  [0.07, -0.38],
  [0.07, -0.14],
  [0.48, 0.12],
  [0.48, 0.22],
  [0.07, 0.1],
  [0.05, 0.34],
  [0.18, 0.44],
  [0.18, 0.5],
  [0, 0.46],
]

/** Half a ship from above, bow to stern: narrower than an aircraft and without wings. */
const VESSEL: [number, number][] = [
  [0, -0.5],
  [0.13, -0.3],
  [0.19, -0.08],
  [0.19, 0.4],
  [0.13, 0.48],
  [0, 0.48],
]

function mover(
  c: CanvasRenderingContext2D,
  size: number,
  { mover: look, color, back }: Extract<ImageSpec, { kind: "mover" }>
) {
  c.translate(size / 2, size / 2)
  c.beginPath()
  if (look === "unknown") c.arc(0, 0, 4, 0, 2 * Math.PI)
  else {
    const length = size - 4
    const half = (look === "vessel" ? VESSEL : AIRCRAFT).map(([x, y]) => [
      x * length,
      y * length,
    ])
    for (const [x, y] of half) c.lineTo(x, y)
    for (const [x, y] of half.reverse()) c.lineTo(-x, y)
    c.closePath()
  }
  // The edge keeps it readable on imagery and over its own track.
  c.strokeStyle = back
  c.lineWidth = 3
  c.lineJoin = "round"
  c.stroke()
  c.fillStyle = color
  c.fill()
}

function mark(
  c: CanvasRenderingContext2D,
  size: number,
  { mark: state, color, back }: Extract<ImageSpec, { kind: "mark" }>
) {
  const mid = size / 2
  const width = state === "checked" ? 4 : 2
  const radius = mid - 3 - width / 2
  // The surround keeps the mark readable on imagery.
  c.fillStyle = back
  c.beginPath()
  c.arc(mid, mid, mid - 1, 0, 2 * Math.PI)
  c.fill()
  c.strokeStyle = color
  c.lineWidth = width
  if (state === "not_checked") {
    const dash = (2 * Math.PI * radius) / 8
    c.setLineDash([dash * 0.6, dash * 0.4])
  }
  c.beginPath()
  c.arc(mid, mid, radius, 0, 2 * Math.PI)
  c.stroke()
  if (state === "ruled_out") {
    c.beginPath()
    c.moveTo(2, mid)
    c.lineTo(size - 2, mid)
    c.stroke()
  }
}
