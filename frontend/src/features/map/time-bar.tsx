import * as React from "react"
import { PauseIcon, PlayIcon } from "lucide-react"

import { Segmented } from "@/components/segmented"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { position, showsUtc, ticks } from "@/features/timeline/model"
import { formatTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  clipped,
  fromField,
  LAST,
  PLAY_EVERY_MS,
  played,
  sliderStep,
  toField,
  windowFault,
  type Span,
  type TimeWindow,
} from "./time-window"

// The time slider under the case map (GEO-003): now, or a stretch of time and a moment in it.

type Choice = "now" | keyof typeof LAST | "dates"

/** One line over the slider: when there is something of a kind. */
export type Lane = { name: string; className: string; spans: Span[] }

const iso = (ms: number) => new Date(ms).toISOString()
/** The date fields as wide as what they hold, in the look of the other fields. */
const FIELD =
  "h-8 rounded-md border border-input bg-transparent px-2 text-base tabular-nums outline-none dark:[color-scheme:dark] focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/40"

const THUMB =
  "[&::-webkit-slider-thumb]:size-4 [&::-webkit-slider-thumb]:appearance-none [&::-webkit-slider-thumb]:rounded-full [&::-webkit-slider-thumb]:border-2 [&::-webkit-slider-thumb]:border-solid [&::-webkit-slider-thumb]:border-card [&::-webkit-slider-thumb]:bg-primary [&::-moz-range-thumb]:box-border [&::-moz-range-thumb]:size-4 [&::-moz-range-thumb]:rounded-full [&::-moz-range-thumb]:border-2 [&::-moz-range-thumb]:border-solid [&::-moz-range-thumb]:border-card [&::-moz-range-thumb]:bg-primary"
const RANGE = cn(
  "my-1.5 h-1.5 w-full cursor-pointer appearance-none rounded-full outline-none focus-visible:ring-3 focus-visible:ring-ring/50",
  THUMB
)

export function TimeBar({
  time,
  onTimeChange,
  lanes,
  waiting,
}: {
  /** `null`: now. */
  time: TimeWindow | null
  onTimeChange: (time: TimeWindow | null) => void
  lanes: Lane[]
  /** The map is still fetching this moment, so playing waits. */
  waiting: boolean
}) {
  const [choice, setChoice] = React.useState<Choice>("now")
  const [playing, setPlaying] = React.useState(false)

  const choose = (next: Choice) => {
    setChoice(next)
    setPlaying(false)
    if (next === "now") onTimeChange(null)
    else if (next !== "dates") {
      const to = Date.now()
      onTimeChange({ from: to - LAST[next].ms, to, at: to })
    }
  }

  const latest = React.useRef({ time, waiting, onTimeChange })
  React.useEffect(() => {
    latest.current = { time, waiting, onTimeChange }
  })
  React.useEffect(() => {
    if (!playing) return
    const timer = window.setInterval(() => {
      const { time: t, waiting: wait, onTimeChange: change } = latest.current
      if (!t || wait) return
      const at = played(t)
      change({ ...t, at })
      if (at >= t.to) setPlaying(false)
    }, PLAY_EVERY_MS)
    return () => window.clearInterval(timer)
  }, [playing])

  const play = () => {
    if (!time) return
    // At the end there is nothing left to play, so it starts over.
    if (!playing && time.at >= time.to) onTimeChange({ ...time, at: time.from })
    setPlaying(!playing)
  }

  return (
    <section
      aria-label="Time on the map"
      className="flex flex-col gap-3 border-t bg-card px-4 py-3"
    >
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <Segmented
          label="Which time"
          value={choice}
          options={[
            { value: "now", label: "Now" },
            ...(["day", "week", "month"] as const).map((value) => ({
              value,
              label: LAST[value].label,
            })),
            { value: "dates", label: "Dates" },
          ]}
          onChange={choose}
        />
        {time ? (
          <span className="flex items-center gap-2.5">
            <Button
              size="icon-sm"
              variant="outline"
              aria-label={playing ? "Pause" : "Play"}
              onClick={play}
            >
              {playing ? <PauseIcon /> : <PlayIcon />}
            </Button>
            <Time
              value={iso(time.at)}
              className="text-lg font-semibold tabular-nums"
            />
          </span>
        ) : choice === "now" ? (
          <p className="min-w-0 flex-1 basis-64 text-sm text-muted-foreground">
            Aircraft and ships are where they are now, with the last 24 hours of
            the watched ones. The rest of the case shows whatever its date.
          </p>
        ) : null}
      </div>
      {choice === "dates" ? (
        <DateFields
          time={time}
          onApply={(from, to) => {
            setPlaying(false)
            onTimeChange({ from, to, at: to })
          }}
        />
      ) : null}
      {time ? (
        <Slider
          time={time}
          lanes={lanes}
          onMove={(at) => {
            setPlaying(false)
            onTimeChange({ ...time, at })
          }}
        />
      ) : null}
    </section>
  )
}

function Slider({
  time,
  lanes,
  onMove,
}: {
  time: TimeWindow
  lanes: Lane[]
  onMove: (at: number) => void
}) {
  const { from, to, at } = time
  const filled = lanes.filter((l) =>
    l.spans.some((s) => clipped(s, [from, to]))
  )
  return (
    <div className="grid grid-cols-[auto_minmax(0,1fr)] items-center gap-x-3 gap-y-1">
      {filled.map((lane) => (
        <React.Fragment key={lane.name}>
          <span className="text-xs text-muted-foreground">{lane.name}</span>
          <LaneBars lane={lane} domain={[from, to]} />
        </React.Fragment>
      ))}
      <input
        type="range"
        aria-label="Moment shown on the map"
        aria-valuetext={formatTime(iso(at)).text}
        min={from}
        max={to}
        step={sliderStep(time)}
        value={at}
        onChange={(e) => onMove(Number(e.target.value))}
        // Drawn here, because the browser's own is white in the dark theme.
        style={{
          background: `linear-gradient(to right, var(--primary) calc(8px + ${(at - from) / (to - from)} * (100% - 16px)), var(--input) 0)`,
        }}
        className={cn("col-start-2 m-0", RANGE)}
      />
      {/* The thumb's middle stops half its width before the ends, so the scale does too. */}
      <div aria-hidden="true" className="relative col-start-2 mx-2 h-4">
        {ticks([from, to], 6).map((t) => (
          <span
            key={t.at}
            className={cn(
              "absolute text-xs whitespace-nowrap text-muted-foreground tabular-nums",
              t.at < 6
                ? ""
                : t.at > 94
                  ? "-translate-x-full"
                  : "-translate-x-1/2"
            )}
            style={{ left: `${t.at}%` }}
          >
            {t.label}
          </span>
        ))}
      </div>
    </div>
  )
}

const LaneBars = React.memo(function LaneBars({
  lane,
  domain: [from, to],
}: {
  lane: Lane
  domain: [number, number]
}) {
  return (
    <div aria-hidden="true" className="relative mx-2 h-1.5">
      {lane.spans.map((s, i) => {
        const part = clipped(s, [from, to])
        if (!part) return null
        const left = position([from, to], part[0])
        return (
          <span
            key={i}
            className={cn(
              "absolute inset-y-0 min-w-0.5 rounded-full",
              lane.className
            )}
            style={{
              left: `${left}%`,
              width: `${position([from, to], part[1]) - left}%`,
            }}
          />
        )
      })}
    </div>
  )
})

function DateFields({
  time,
  onApply,
}: {
  time: TimeWindow | null
  onApply: (from: number, to: number) => void
}) {
  const utc = showsUtc()
  // Starts from the stretch that was shown, or the last day.
  const [first, setFirst] = React.useState(() =>
    toField(time?.from ?? Date.now() - LAST.day.ms, utc)
  )
  const [last, setLast] = React.useState(() =>
    toField(time?.to ?? Date.now(), utc)
  )
  const [fault, setFault] = React.useState<string | null>(null)
  return (
    <form
      aria-label="Dates to show"
      className="flex flex-wrap items-center gap-x-3 gap-y-2 text-sm"
      onSubmit={(e) => {
        e.preventDefault()
        const [from, to] = [fromField(first, utc), fromField(last, utc)]
        const wrong = windowFault(from, to)
        setFault(wrong)
        if (!wrong) onApply(from!, to!)
      }}
    >
      <label className="flex items-center gap-2">
        From
        <input
          type="datetime-local"
          value={first}
          onChange={(e) => setFirst(e.target.value)}
          className={FIELD}
        />
      </label>
      <label className="flex items-center gap-2">
        to
        <input
          type="datetime-local"
          value={last}
          onChange={(e) => setLast(e.target.value)}
          className={FIELD}
        />
      </label>
      {utc ? <span className="text-muted-foreground">UTC</span> : null}
      <Button type="submit" size="sm" variant="outline">
        Show
      </Button>
      {fault ? (
        <p role="alert" className="text-destructive">
          {fault}
        </p>
      ) : null}
    </form>
  )
}
