import * as React from "react"

import { boxBetween, type Bbox } from "./model"

/** Dragging a box over a picture. Spread `handlers` on the element that `surface` holds; it has to be
 * exactly as large as the picture. A press on a button inside it is that button's. */
export function useBoxDrag(onDraw?: (box: Bbox) => void) {
  const surface = React.useRef<HTMLDivElement>(null)
  const start = React.useRef<{ x: number; y: number } | null>(null)
  const [dragBox, setDragBox] = React.useState<Bbox | null>(null)

  const at = (e: React.PointerEvent) => {
    const rect = surface.current?.getBoundingClientRect()
    if (!rect || rect.width === 0 || rect.height === 0) return null
    return {
      x: (e.clientX - rect.left) / rect.width,
      y: (e.clientY - rect.top) / rect.height,
    }
  }
  const handlers = {
    onPointerDown: (e: React.PointerEvent<HTMLDivElement>) => {
      if (!onDraw || e.button !== 0) return
      if ((e.target as HTMLElement).closest("button")) return
      const p = at(e)
      if (!p) return
      e.currentTarget.setPointerCapture?.(e.pointerId)
      start.current = p
    },
    onPointerMove: (e: React.PointerEvent) => {
      const p = at(e)
      if (start.current && p) setDragBox(boxBetween(start.current, p))
    },
    onPointerUp: (e: React.PointerEvent) => {
      const p = at(e)
      const box = start.current && p ? boxBetween(start.current, p) : null
      start.current = null
      setDragBox(null)
      if (box) onDraw?.(box)
    },
    onPointerCancel: () => {
      start.current = null
      setDragBox(null)
    },
  }
  return { surface, dragBox, handlers }
}

export function boxStyle([x0, y0, x1, y1]: Bbox): React.CSSProperties {
  return {
    left: `${x0 * 100}%`,
    top: `${y0 * 100}%`,
    width: `${(x1 - x0) * 100}%`,
    height: `${(y1 - y0) * 100}%`,
  }
}
