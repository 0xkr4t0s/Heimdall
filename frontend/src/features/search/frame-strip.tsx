import { CheckIcon, CropIcon, XIcon } from "lucide-react"

import { Button } from "@/components/ui/button"
import { GeolocateButton } from "@/features/geolocate/geolocate-button"
import { cn } from "@/lib/utils"
import { evidenceUrl, frameLabel, type Frame } from "./model"

/** MV-001: the frames of a video (or the images of a search) to pick from. Each frame is a toggle. */
export function FrameStrip({
  caseId,
  frames,
  selected,
  onToggle,
  onCrop,
  onRemove,
  removable = () => true,
  onSeek,
  geolocate = false,
  busy,
}: {
  caseId: string
  frames: Frame[]
  selected: ReadonlySet<string>
  onToggle?: (sha256: string) => void
  onCrop?: (frame: Frame) => void
  onRemove?: (frame: Frame) => void
  /** Which frames get a Remove button; all of them by default. */
  removable?: (frame: Frame) => boolean
  onSeek?: (seconds: number) => void
  /** Offer "Geolocate" on each frame (UI-006): opens a geolocation investigation on it. */
  geolocate?: boolean
  busy?: boolean
}) {
  return (
    <ul
      aria-label="Frames"
      aria-busy={busy}
      className="grid max-h-[480px] grid-cols-[repeat(auto-fill,minmax(136px,1fr))] gap-3 overflow-y-auto p-1"
    >
      {frames.map((frame) => {
        const on = selected.has(frame.sha256)
        const label = frameLabel(frame, frames)
        return (
          <li key={frame.sha256} className="flex min-w-0 flex-col gap-1.5">
            <button
              type="button"
              aria-pressed={onToggle ? on : undefined}
              aria-label={label}
              title={`SHA-256 ${frame.sha256}`}
              disabled={!onToggle}
              onClick={() => {
                onToggle?.(frame.sha256)
                if (frame.timestampS != null) onSeek?.(frame.timestampS)
              }}
              className={cn(
                "relative aspect-video w-full overflow-hidden rounded-lg bg-media outline-offset-2",
                on && "ring-3 ring-primary"
              )}
            >
              <img
                src={evidenceUrl(frame.sha256, caseId)}
                alt=""
                loading="lazy"
                className="size-full object-contain"
              />
              {on ? (
                <span className="absolute top-1.5 left-1.5 flex size-5 items-center justify-center rounded-full bg-primary text-primary-foreground">
                  <CheckIcon className="size-3.5" aria-hidden="true" />
                </span>
              ) : null}
            </button>
            <div className="flex items-center gap-1">
              <span
                title={label}
                className="min-w-0 flex-1 truncate font-mono text-xs text-text-secondary"
              >
                {label}
              </span>
              {geolocate ? (
                <GeolocateButton
                  caseId={caseId}
                  sha256={frame.sha256}
                  iconOnly
                  label={`Geolocate ${label}`}
                />
              ) : null}
              {onCrop ? (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Crop ${label}`}
                  title="Crop"
                  onClick={() => onCrop(frame)}
                >
                  <CropIcon />
                </Button>
              ) : null}
              {onRemove && removable(frame) ? (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Remove ${label}`}
                  title="Remove"
                  onClick={() => onRemove(frame)}
                >
                  <XIcon />
                </Button>
              ) : null}
            </div>
          </li>
        )
      })}
    </ul>
  )
}
