import { timecode } from "@/features/search/model"
import { cn } from "@/lib/utils"
import { evidenceUrl, type VideoFrame } from "./model"

/** GEO-019: the frames of a video that were opened, in the video's order, to pick one from. */
export function OpenedFrames({
  caseId,
  frames,
  selected,
  onSelect,
}: {
  caseId: string
  frames: VideoFrame[]
  selected: string | null
  onSelect: (frame: VideoFrame | null) => void
}) {
  return (
    <ul
      aria-label="Opened frames"
      className="flex shrink-0 gap-2 overflow-x-auto p-1"
    >
      {frames.map((frame, i) => {
        const on = frame.sha256 === selected
        const at = frame.atS === null ? `Frame ${i + 1}` : timecode(frame.atS)
        const clues =
          frame.clues === 0
            ? null
            : `${frame.clues} ${frame.clues === 1 ? "clue" : "clues"}`
        return (
          <li key={frame.sha256} className="shrink-0">
            <button
              type="button"
              aria-pressed={on}
              aria-label={[
                frame.atS === null ? at : `Frame at ${at}`,
                ...(clues ? [clues] : []),
              ].join(", ")}
              onClick={() => onSelect(on ? null : frame)}
              className="flex w-28 flex-col gap-1 rounded-lg text-left text-xs text-muted-foreground outline-offset-2"
            >
              <img
                src={evidenceUrl(frame.sha256, caseId)}
                alt=""
                loading="lazy"
                className={cn(
                  "aspect-video w-full rounded-lg bg-media object-contain",
                  on && "ring-3 ring-primary"
                )}
              />
              <span className="flex justify-between gap-2 px-0.5">
                <span className="font-mono tabular-nums">{at}</span>
                {clues ? <span>{clues}</span> : null}
              </span>
            </button>
          </li>
        )
      })}
    </ul>
  )
}
