import * as React from "react"

import { Button } from "@/components/ui/button"
import { Switch } from "@/components/ui/switch"
import { cn } from "@/lib/utils"
import { conflictKey, type ConflictPlace } from "./case-map"

// The conflict events beside the case map (GEO-006): the places news reports name, and under the
// chosen one its reports with their articles.

const PLACES = 20
const REPORTS = 10

const siteOf = (url: string) =>
  URL.canParse(url) ? new URL(url).hostname.replace(/^www\./, "") : "article"

export function ConflictSection({
  places,
  shown,
  onShownChange,
  selected,
  onSelect,
}: {
  places: ConflictPlace[]
  /** Whether they are on the map. */
  shown: boolean
  onShownChange: (shown: boolean) => void
  selected: string | null
  onSelect: (place: ConflictPlace) => void
}) {
  const [all, setAll] = React.useState(false)
  // A place chosen on the map is listed even when it is further down.
  const listed = places.filter(
    (p, i) => all || i < PLACES || conflictKey(p) === selected
  )
  return (
    <section aria-labelledby="map-conflicts" className="flex flex-col gap-2">
      <div className="flex items-center gap-2">
        <span
          aria-hidden="true"
          className="size-2.5 shrink-0 rounded-full bg-chart-3"
        />
        <h2 id="map-conflicts" className="font-semibold">
          Conflict events in the news
        </h2>
        <Switch
          size="sm"
          className="ml-auto"
          aria-label="Show conflict events on the map"
          checked={shown}
          onCheckedChange={onShownChange}
        />
      </div>
      <p className="text-sm text-muted-foreground">
        GDELT's software read these out of news articles, and nobody checked
        them. Kind and place are often wrong, so read the article. A dot marks
        the town, not the spot.
      </p>
      {places.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          No reports from this time.
        </p>
      ) : null}
      <ul className="flex flex-col gap-1.5">
        {listed.map((p) => {
          const key = conflictKey(p)
          const open = selected === key
          return (
            <li
              key={key}
              className={cn(
                "flex flex-col gap-2 rounded-lg border p-2.5",
                open && "border-primary bg-selection"
              )}
            >
              <button
                type="button"
                aria-pressed={open}
                onClick={() => onSelect(p)}
                className="flex flex-col items-start rounded-sm text-left"
              >
                <span className="font-medium break-words">{p.name}</span>
                <span className="text-sm text-text-secondary">
                  {p.reports.length === 1
                    ? "1 report"
                    : `${p.reports.length} reports`}
                  , the newest of {p.reports[0].date}
                </span>
              </button>
              {open ? <Reports key={key} place={p} /> : null}
            </li>
          )
        })}
      </ul>
      {listed.length < places.length ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          onClick={() => setAll(true)}
        >
          Show all {places.length} places
        </Button>
      ) : null}
    </section>
  )
}

function Reports({ place }: { place: ConflictPlace }) {
  const [all, setAll] = React.useState(false)
  const reports = all ? place.reports : place.reports.slice(0, REPORTS)
  return (
    <>
      <ul className="flex flex-col gap-1.5 text-sm">
        {reports.map((r) => (
          <li key={r.event_id}>
            {r.date} {r.event_type}
            {r.actors.length ? ` (${r.actors.join(", ")})` : ""}
            {r.url ? (
              <>
                {": "}
                <a
                  href={r.url}
                  target="_blank"
                  rel="noreferrer noopener"
                  className="break-words text-accent-foreground hover:underline"
                >
                  {siteOf(r.url)}
                </a>
              </>
            ) : null}
          </li>
        ))}
      </ul>
      {reports.length < place.reports.length ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          onClick={() => setAll(true)}
        >
          Show all {place.reports.length} reports
        </Button>
      ) : null}
    </>
  )
}
