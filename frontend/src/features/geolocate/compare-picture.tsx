import * as React from "react"

import { cn } from "@/lib/utils"
import { closeUp, type Size } from "./check"
import type { Bbox } from "./model"
import { boxStyle, useBoxDrag } from "./use-box-drag"

// The pictures of the check screen (UI-008): one large, with a numbered box per clue, and the
// close-ups of one clue in each of the two.

export type NumberedRegion = {
  id: string
  number: number
  name: string
  box: Bbox
}

/** The size of a picture once it has loaded. */
function useNaturalSize() {
  const [size, setSize] = React.useState<Size | null>(null)
  const onLoad = (e: React.SyntheticEvent<HTMLImageElement>) => {
    const { naturalWidth: width, naturalHeight: height } = e.currentTarget
    if (width && height) setSize({ width, height })
  }
  return { size, onLoad }
}

/** A picture as large as its half of the screen allows. Dragging draws the selected clue's region. */
export function ComparePicture({
  src,
  alt,
  testId,
  regions,
  selectedId,
  onSelect,
  onDraw,
}: {
  src: string
  alt: string
  testId: string
  regions: NumberedRegion[]
  selectedId: string | null
  onSelect: (id: string) => void
  onDraw?: (box: Bbox) => void
}) {
  const { surface, dragBox, handlers } = useBoxDrag(onDraw)
  const { size, onLoad } = useNaturalSize()
  const ratio = size ? size.width / size.height : null
  // The selected one last, so that it lies on top.
  const drawn = [...regions].sort(
    (a, b) => Number(a.id === selectedId) - Number(b.id === selectedId)
  )
  return (
    <div className="flex h-(--picture-h) items-center justify-center overflow-hidden rounded-lg bg-media">
      <div
        ref={surface}
        data-testid={testId}
        className={cn(
          // The dark theme's colours in both themes: the light ones are too dark to see on a photo.
          "dark relative max-h-full touch-none select-none",
          onDraw && "cursor-crosshair"
        )}
        style={
          ratio
            ? {
                aspectRatio: ratio,
                width: `min(100%, calc(var(--picture-h) * ${ratio}))`,
              }
            : undefined
        }
        {...handlers}
      >
        <img
          src={src}
          alt={alt}
          draggable={false}
          onLoad={onLoad}
          className={cn("block", size ? "size-full" : "max-h-(--picture-h)")}
        />
        {drawn.map((r) => {
          const on = r.id === selectedId
          return (
            // The box lets a drag through, so a region can be drawn inside another; its number is
            // the button.
            <div
              key={r.id}
              data-testid={`${testId}-region`}
              className={cn(
                "pointer-events-none absolute rounded-[3px] border-2 border-foreground shadow-[0_0_0_1px_rgb(0_0_0_/_0.45)]",
                on && "border-[3px] border-ring"
              )}
              style={boxStyle(r.box)}
            >
              <button
                type="button"
                aria-label={`Clue ${r.number}: ${r.name}`}
                aria-pressed={on}
                onClick={() => onSelect(r.id)}
                className={cn(
                  "pointer-events-auto absolute -left-0.5 flex h-5 min-w-5 items-center justify-center rounded-[3px] bg-foreground px-1 text-xs font-bold text-background outline-offset-2",
                  // Above the box, unless that would be outside the picture.
                  r.box[1] < 0.08 ? "-top-0.5" : "-top-[22px]",
                  on && "-left-[3px] bg-ring"
                )}
              >
                {r.number}
              </button>
            </div>
          )
        })}
        {dragBox ? (
          <div
            aria-hidden="true"
            className="pointer-events-none absolute rounded-[3px] border-2 border-primary-foreground bg-primary/20 outline-1 outline-primary"
            style={boxStyle(dragBox)}
          />
        ) : null}
      </div>
    </div>
  )
}

const ASPECT = 5 / 4

/** One region of a picture, as large as the frame allows. Without a region, the whole picture. */
export function CloseUp({
  src,
  alt,
  box,
  caption,
}: {
  src: string
  alt: string
  box: Bbox | null
  caption?: string
}) {
  const { size, onLoad } = useNaturalSize()
  const at = size && closeUp(box, size, ASPECT)
  return (
    <div
      className="relative min-w-0 flex-1 overflow-hidden rounded-md bg-media"
      style={{ aspectRatio: ASPECT }}
    >
      <img
        src={src}
        alt={alt}
        draggable={false}
        onLoad={onLoad}
        className={cn("absolute max-w-none", !at && "size-full object-contain")}
        style={
          at
            ? {
                left: `${at.left}%`,
                top: `${at.top}%`,
                width: `${at.width}%`,
                height: `${at.height}%`,
              }
            : undefined
        }
      />
      {caption ? (
        <span className="dark absolute inset-x-0 bottom-0 bg-background/80 px-1.5 py-1 text-xs text-foreground">
          {caption}
        </span>
      ) : null}
    </div>
  )
}
