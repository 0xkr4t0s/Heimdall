import * as React from "react"

import { Segmented } from "@/components/segmented"
import { evidenceUrl } from "@/features/search/model"
import { cn } from "@/lib/utils"
import { takenAt, takenOn, type Pair, type Picture } from "./model"

// Two pictures of one place laid over each other, with a divider to swipe (GEO-005). The divider is a
// range input that covers the pictures, so it works with a pointer, a finger and the keyboard.

const ZOOMS = ["1", "2", "4"] as const
type Zoom = (typeof ZOOMS)[number]

/** Left, top, right, bottom as fractions of a picture. */
type Box = [number, number, number, number]

type Side = "before" | "after"
const LABEL: Record<Side, string> = { before: "Before", after: "After" }

export function SwipeView({
  pair,
  caseId,
  width,
  height,
  boxes = [],
}: {
  pair: Pair
  caseId: string
  /** The size of both pictures: they are on one frame. */
  width: number
  height: number
  /** Outlined and numbered on both: left, top, right, bottom as fractions. */
  boxes?: Box[]
}) {
  const [layout, setLayout] = React.useState<"swipe" | "side">("swipe")
  const [zoom, setZoom] = React.useState<Zoom>("1")
  // At 1× a picture fits the width there is and the height of the window.
  const fit = `max(24rem, 100svh - 20rem) * ${width / height}`
  const size = {
    width: `calc(min(100%, ${fit}) * ${zoom})`,
    aspectRatio: `${width} / ${height}`,
  }
  const Stage = layout === "swipe" ? Swipe : SideBySide

  return (
    <div className="flex min-w-0 flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <Segmented
          label="Layout"
          value={layout}
          options={[
            { value: "swipe", label: "Swipe" },
            { value: "side", label: "Side by side" },
          ]}
          onChange={setLayout}
        />
        <Segmented
          label="Zoom"
          value={zoom}
          options={ZOOMS.map((z) => ({ value: z, label: `${z}×` }))}
          onChange={setZoom}
        />
      </div>
      <Stage
        pair={pair}
        caseId={caseId}
        zoom={zoom}
        size={size}
        boxes={boxes}
      />
      <p className="text-xs text-muted-foreground">
        {[...new Set([pair.before.credit, pair.after.credit])].join(". ")}
      </p>
    </div>
  )
}

type StageProps = {
  pair: Pair
  caseId: string
  zoom: Zoom
  size: React.CSSProperties
  boxes: Box[]
}

const FRAME =
  "max-h-[max(24rem,100svh-20rem)] overflow-auto rounded-xl border bg-media"

/** Keeps the middle of a scrolled picture in the middle when the zoom changes. */
function useCentre(zoom: Zoom) {
  const frame = React.useRef<HTMLDivElement>(null)
  const centre = React.useRef({ x: 0.5, y: 0.5 })
  React.useLayoutEffect(() => {
    const el = frame.current
    if (!el) return
    el.scrollLeft = centre.current.x * el.scrollWidth - el.clientWidth / 2
    el.scrollTop = centre.current.y * el.scrollHeight - el.clientHeight / 2
  }, [zoom])
  const onScroll = () => {
    const el = frame.current
    if (!el?.scrollWidth || !el.scrollHeight) return
    centre.current = {
      x: (el.scrollLeft + el.clientWidth / 2) / el.scrollWidth,
      y: (el.scrollTop + el.clientHeight / 2) / el.scrollHeight,
    }
  }
  return { frame, onScroll }
}

function Swipe({ pair, caseId, zoom, size, boxes }: StageProps) {
  const { frame, onScroll } = useCentre(zoom)
  const [position, setPosition] = React.useState(50)
  // Both are clipped, so that a hole in one picture never shows the other.
  const clip: Record<Side, string> = {
    before: `inset(0 ${100 - position}% 0 0)`,
    after: `inset(0 0 0 ${position}%)`,
  }
  return (
    <div className="relative">
      <div ref={frame} onScroll={onScroll} className={FRAME}>
        <div className="relative mx-auto" style={size}>
          {(["before", "after"] as const).map((side) => (
            <PictureImage
              key={side}
              side={side}
              picture={pair[side]}
              caseId={caseId}
              className="absolute inset-0"
              style={{ clipPath: clip[side] }}
            />
          ))}
          <Outlines boxes={boxes} />
          <input
            type="range"
            min={0}
            max={100}
            step={0.5}
            value={position}
            onChange={(e) => setPosition(Number(e.target.value))}
            aria-label="Divider between before and after"
            aria-valuetext={`${Math.round(position)}% before`}
            className="peer absolute inset-0 z-10 m-0 size-full cursor-ew-resize touch-pan-y appearance-none opacity-0 [&::-moz-range-thumb]:w-px [&::-moz-range-thumb]:border-0 [&::-webkit-slider-thumb]:h-full [&::-webkit-slider-thumb]:w-px [&::-webkit-slider-thumb]:appearance-none"
          />
          <div
            aria-hidden="true"
            data-testid="divider"
            className="pointer-events-none absolute inset-y-0 w-0.5 -translate-x-1/2 bg-card shadow-[0_0_0_1px_var(--border)] peer-focus-visible:shadow-[0_0_0_3px_var(--ring)] dark:bg-foreground"
            style={{ left: `${position}%` }}
          >
            <span className="absolute top-1/2 left-1/2 flex h-9 w-5 -translate-1/2 items-center justify-center gap-0.5 rounded-full border bg-card">
              <span className="h-3.5 w-px bg-muted-foreground" />
              <span className="h-3.5 w-px bg-muted-foreground" />
            </span>
          </div>
        </div>
      </div>
      <DateChip side="before" picture={pair.before} className="left-2" />
      <DateChip side="after" picture={pair.after} className="right-2" />
    </div>
  )
}

function SideBySide({ pair, caseId, zoom, size, boxes }: StageProps) {
  const before = useCentre(zoom)
  const after = useCentre(zoom)
  const sides = { before, after }
  const follow = (from: Side) => {
    sides[from].onScroll()
    const source = sides[from].frame.current
    const target = sides[from === "before" ? "after" : "before"].frame.current
    if (!source || !target) return
    // Setting the same value again fires no event, so the two don't chase each other.
    target.scrollLeft = source.scrollLeft
    target.scrollTop = source.scrollTop
  }
  return (
    <div className="grid grid-cols-2 gap-2">
      {(["before", "after"] as const).map((side) => (
        <div key={side} className="relative min-w-0">
          <div
            ref={sides[side].frame}
            onScroll={() => follow(side)}
            className={FRAME}
          >
            <div className="relative mx-auto" style={size}>
              <PictureImage
                side={side}
                picture={pair[side]}
                caseId={caseId}
                className="absolute inset-0"
              />
              <Outlines boxes={boxes} />
            </div>
          </div>
          <DateChip side={side} picture={pair[side]} className="left-2" />
        </div>
      ))}
    </div>
  )
}

function Outlines({ boxes }: { boxes: Box[] }) {
  const percent = (share: number) => `${share * 100}%`
  return boxes.map(([left, top, right, bottom], i) => (
    <span
      key={i}
      aria-hidden="true"
      data-testid="outline"
      className="pointer-events-none absolute border-2 border-white shadow-[0_0_0_1px_black,inset_0_0_0_1px_black]"
      style={{
        left: percent(left),
        top: percent(top),
        width: percent(right - left),
        height: percent(bottom - top),
      }}
    >
      <span className="absolute bottom-full left-0 mb-0.5 rounded-sm bg-black px-1 text-xs font-semibold text-white tabular-nums">
        {i + 1}
      </span>
    </span>
  ))
}

function PictureImage({
  side,
  picture,
  caseId,
  className,
  style,
}: {
  side: Side
  picture: Picture
  caseId: string
  className?: string
  style?: React.CSSProperties
}) {
  return (
    <img
      src={evidenceUrl(picture.sha256, caseId)}
      alt={`${LABEL[side]}: the place on ${takenAt(picture.acquired_at)}`}
      draggable={false}
      className={cn("size-full select-none", className)}
      style={style}
    />
  )
}

function DateChip({
  side,
  picture,
  className,
}: {
  side: Side
  picture: Picture
  className: string
}) {
  return (
    <span
      className={cn(
        "pointer-events-none absolute top-2 rounded-md border bg-card px-2 py-0.5 text-sm",
        className
      )}
    >
      <span className="font-semibold">{LABEL[side]}</span>{" "}
      {takenOn(picture.acquired_at)}
    </span>
  )
}
