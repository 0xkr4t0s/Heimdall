import * as React from "react"

import { readPreference, writePreference } from "@/lib/preferences"
import { cn } from "@/lib/utils"

// Three resizable panes (docs/12-ui-design.md §5, 13 §11): media, map, trail. The side panes have a
// width in pixels and the middle takes the rest. Each divider is a real separator: drag it, or focus
// it and use the arrow keys (Home and End jump to the limits). Widths are remembered per browser.

const MIN_SIDE = 260
const MIN_CENTRE = 360
const STEP = 24

function stored(key: string, fallback: number): number {
  const v = Number(readPreference(key))
  return Number.isFinite(v) && v >= MIN_SIDE ? v : fallback
}

export function PaneLayout({
  left,
  centre,
  right,
  className,
}: {
  left: React.ReactNode
  centre: React.ReactNode
  right: React.ReactNode
  className?: string
}) {
  const root = React.useRef<HTMLDivElement>(null)
  const [widths, setWidths] = React.useState(() => ({
    left: stored("geolocate.pane.media", 340),
    right: stored("geolocate.pane.trail", 320),
  }))
  const [total, setTotal] = React.useState(0)
  React.useLayoutEffect(() => {
    const el = root.current
    if (!el) return
    const measure = () => setTotal(el.getBoundingClientRect().width)
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    return () => observer.disconnect()
  }, [])

  // What fits now: the remembered widths, shrunk so the map keeps its minimum.
  const room = total > 0 ? Math.max(0, total - MIN_CENTRE) : Infinity
  const over = Math.max(0, widths.left + widths.right - room)
  const fit = {
    left: Math.max(MIN_SIDE, widths.left - over / 2),
    right: Math.max(MIN_SIDE, widths.right - over / 2),
  }
  const maxFor = (side: "left" | "right") =>
    total > 0
      ? Math.max(
          MIN_SIDE,
          total - MIN_CENTRE - fit[side === "left" ? "right" : "left"]
        )
      : 640

  const set = (side: "left" | "right", px: number) => {
    const next = Math.round(Math.min(maxFor(side), Math.max(MIN_SIDE, px)))
    setWidths((w) => ({ ...w, [side]: next }))
    writePreference(
      side === "left" ? "geolocate.pane.media" : "geolocate.pane.trail",
      String(next)
    )
  }

  const divider = (side: "left" | "right", label: string) => {
    const sign = side === "left" ? 1 : -1
    return (
      <div
        role="separator"
        tabIndex={0}
        aria-orientation="vertical"
        aria-label={label}
        aria-valuenow={Math.round(fit[side])}
        aria-valuemin={MIN_SIDE}
        aria-valuemax={Math.round(maxFor(side))}
        className="group relative z-10 -mx-1 w-2 shrink-0 cursor-col-resize touch-none outline-none"
        onKeyDown={(e) => {
          if (e.key === "ArrowLeft") set(side, fit[side] - sign * STEP)
          else if (e.key === "ArrowRight") set(side, fit[side] + sign * STEP)
          else if (e.key === "Home") set(side, MIN_SIDE)
          else if (e.key === "End") set(side, maxFor(side))
          else return
          e.preventDefault()
        }}
        onPointerDown={(e) => {
          e.currentTarget.setPointerCapture(e.pointerId)
          const startX = e.clientX
          const start = fit[side]
          const target = e.currentTarget
          const move = (m: PointerEvent) =>
            set(side, start + sign * (m.clientX - startX))
          const up = () => {
            target.removeEventListener("pointermove", move)
            target.removeEventListener("pointerup", up)
            target.removeEventListener("pointercancel", up)
          }
          target.addEventListener("pointermove", move)
          target.addEventListener("pointerup", up)
          target.addEventListener("pointercancel", up)
        }}
      >
        <span
          aria-hidden="true"
          className="absolute inset-y-0 left-1/2 w-px -translate-x-1/2 bg-border group-hover:w-0.5 group-hover:bg-primary group-focus-visible:w-0.5 group-focus-visible:bg-ring"
        />
      </div>
    )
  }

  return (
    <div ref={root} className={cn("flex min-h-0 min-w-0", className)}>
      <div
        className="flex min-h-0 shrink-0 flex-col"
        style={{ width: fit.left }}
      >
        {left}
      </div>
      {divider("left", "Resize the media pane")}
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">{centre}</div>
      {divider("right", "Resize the trail pane")}
      <div
        className="flex min-h-0 shrink-0 flex-col"
        style={{ width: fit.right }}
      >
        {right}
      </div>
    </div>
  )
}
