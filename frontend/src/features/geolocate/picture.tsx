import * as React from "react"

import type { ClueView } from "@/api/gen/types.gen"
import { cn } from "@/lib/utils"
import {
  boxBetween,
  boxFromPercent,
  clueName,
  isBbox,
  type Bbox,
} from "./model"
import { CLUE_STATUS, inputClass } from "./parts"

// A picture with regions on it, and the same regions as numbers: used for clues in the media pane
// and for what is compared in the confirm dialog.

const BOX_STYLE: Record<string, string> = {
  proposed: "border-ai border-dashed",
  accepted: "border-primary",
  rejected: "border-muted-foreground border-dashed opacity-60",
}

/** A picture to mark a region on by dragging, with the clue boxes it already carries. */
export function Picture({
  src,
  alt = "Subject",
  testId = "subject-surface",
  clues = [],
  selectedClueId = null,
  onSelectClue,
  draftBox,
  onDraw,
  className,
}: {
  src: string
  alt?: string
  testId?: string
  clues?: ClueView[]
  selectedClueId?: string | null
  onSelectClue?: (id: string | null) => void
  draftBox: Bbox | null
  onDraw?: (box: Bbox) => void
  /** Sizes the image; the default fits the media pane. */
  className?: string
}) {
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
  const shown = dragBox ?? draftBox

  return (
    <div className="flex justify-center rounded-lg bg-media">
      <div
        ref={surface}
        data-testid={testId}
        className={cn(
          "relative touch-none select-none",
          onDraw && "cursor-crosshair"
        )}
        onPointerDown={(e) => {
          if (!onDraw || e.button !== 0) return
          if ((e.target as HTMLElement).closest("button")) return
          const p = at(e)
          if (!p) return
          e.currentTarget.setPointerCapture?.(e.pointerId)
          start.current = p
        }}
        onPointerMove={(e) => {
          const p = at(e)
          if (start.current && p) setDragBox(boxBetween(start.current, p))
        }}
        onPointerUp={(e) => {
          const p = at(e)
          const box = start.current && p ? boxBetween(start.current, p) : null
          start.current = null
          setDragBox(null)
          if (box) onDraw?.(box)
        }}
        onPointerCancel={() => {
          start.current = null
          setDragBox(null)
        }}
      >
        <img
          src={src}
          alt={alt}
          draggable={false}
          className={cn(
            "block max-h-[55vh] w-auto max-w-full rounded-lg",
            className
          )}
        />
        {clues.map((clue) =>
          isBbox(clue.bbox) ? (
            <button
              key={clue.id}
              type="button"
              aria-label={`Clue: ${clueName(clue)}, ${CLUE_STATUS[clue.status] ?? clue.status}`}
              aria-pressed={clue.id === selectedClueId}
              title={clueName(clue)}
              onClick={() =>
                onSelectClue?.(clue.id === selectedClueId ? null : clue.id)
              }
              className={cn(
                "absolute cursor-pointer rounded-[3px] border-2 bg-transparent shadow-[0_0_0_1px_rgb(0_0_0_/_0.35)] outline-offset-2",
                BOX_STYLE[clue.status] ?? "border-primary",
                clue.id === selectedClueId &&
                  "bg-primary/15 shadow-[0_0_0_2px_var(--ring)]"
              )}
              style={boxStyle(clue.bbox)}
            />
          ) : null
        )}
        {shown ? (
          <div
            aria-hidden="true"
            data-testid="draft-box"
            className="pointer-events-none absolute rounded-[3px] border-2 border-primary-foreground bg-primary/20 outline-1 outline-primary"
            style={boxStyle(shown)}
          />
        ) : null}
      </div>
    </div>
  )
}

function boxStyle([x0, y0, x1, y1]: Bbox): React.CSSProperties {
  return {
    left: `${x0 * 100}%`,
    top: `${y0 * 100}%`,
    width: `${(x1 - x0) * 100}%`,
    height: `${(y1 - y0) * 100}%`,
  }
}

const BOX_FIELDS = ["Left", "Top", "Right", "Bottom"] as const

/** The four empty fields: no region. */
export const NO_BOX = ["", "", "", ""]

/** What the four fields say: a box, nothing, or something that isn't one. */
export function readRegion(percent: string[]): {
  box: Bbox | null
  invalid: boolean
} {
  const box = boxFromPercent(percent)
  return {
    box,
    invalid: box === null && percent.some((v) => v.trim() !== ""),
  }
}

/** A region by keyboard: the same box as a drag over the picture. */
export function RegionFields({
  legend,
  percent,
  onPercent,
  invalid,
}: {
  legend: string
  percent: string[]
  onPercent: (percent: string[]) => void
  invalid: boolean
}) {
  return (
    <fieldset className="flex flex-col gap-1">
      <legend className="text-xs font-medium">{legend}</legend>
      <div className="grid grid-cols-4 gap-1.5">
        {BOX_FIELDS.map((name, i) => (
          <label
            key={name}
            className="flex flex-col gap-0.5 text-[11px] text-muted-foreground"
          >
            {name}
            <input
              inputMode="decimal"
              value={percent[i]}
              onChange={(e) =>
                onPercent(percent.map((v, j) => (j === i ? e.target.value : v)))
              }
              className={cn(inputClass, "font-mono tabular-nums")}
            />
          </label>
        ))}
      </div>
      {invalid ? (
        <p role="alert" className="text-xs text-destructive">
          Give four numbers from 0 to 100, with right past left and bottom past
          top.
        </p>
      ) : null}
    </fieldset>
  )
}
