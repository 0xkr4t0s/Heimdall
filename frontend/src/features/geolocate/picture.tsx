import type { ClueView } from "@/api/gen/types.gen"
import { MARK_LABEL } from "@/components/state-mark"
import { cn } from "@/lib/utils"
import { boxFromPercent, clueName, isBbox, markOf, type Bbox } from "./model"
import { inputClass } from "./parts"
import { boxStyle, useBoxDrag } from "./use-box-drag"

// A picture with regions on it, and the same regions as numbers: used for clues in the media pane
// and for what is compared in the confirm dialog. The check screen has its own (compare-picture.tsx).

// The state marks as boxes (12 §6): dashed, solid, struck through.
const BOX_STYLE: Record<ReturnType<typeof markOf>, string> = {
  not_checked: "border-ai border-dashed",
  checked: "border-success",
  ruled_out:
    "border-muted-foreground bg-[linear-gradient(to_top_right,transparent_calc(50%-1px),var(--muted-foreground)_calc(50%-1px),var(--muted-foreground)_calc(50%+1px),transparent_calc(50%+1px))]",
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
  const { surface, dragBox, handlers } = useBoxDrag(onDraw)
  const shown = dragBox ?? draftBox

  return (
    <div className="flex justify-center rounded-lg bg-media">
      <div
        ref={surface}
        data-testid={testId}
        className={cn(
          // The dark theme's colours in both themes: the light ones are too dark to see on a photo.
          "dark relative touch-none select-none",
          onDraw && "cursor-crosshair"
        )}
        {...handlers}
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
              aria-label={`Clue: ${clueName(clue)}, ${MARK_LABEL[markOf(clue.status)]}`}
              aria-pressed={clue.id === selectedClueId}
              title={clueName(clue)}
              onClick={() =>
                onSelectClue?.(clue.id === selectedClueId ? null : clue.id)
              }
              className={cn(
                "absolute cursor-pointer rounded-[3px] border-2 bg-transparent shadow-[0_0_0_1px_rgb(0_0_0_/_0.35)] outline-offset-2",
                BOX_STYLE[markOf(clue.status)],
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
            className="flex flex-col gap-0.5 text-xs text-muted-foreground"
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
