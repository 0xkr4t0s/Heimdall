import * as React from "react"
import { CrosshairIcon } from "lucide-react"

import { Button } from "@/components/ui/button"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { parsePoint } from "@/features/geolocate/model"
import { fromField, toField } from "@/features/map/time-window"
import { showsUtc } from "@/features/timeline/model"
import { DEFAULT_KM, MAX_KM, windowFault, type NearbySearch } from "./model"

/** Place, distance and time. Search puts them in the address, which asks. */
export function QuestionForm({
  search,
  at,
  onAtChange,
  picking,
  onPickingChange,
  onSearch,
}: {
  search: NearbySearch
  /** The place as typed or clicked, which the map shows before it is asked. */
  at: string
  onAtChange: (at: string) => void
  picking: boolean
  onPickingChange: (picking: boolean) => void
  onSearch: (next: NearbySearch) => void
}) {
  const utc = showsUtc()
  const field = (iso?: string) => (iso ? toField(Date.parse(iso), utc) : "")
  const [km, setKm] = React.useState(String(search.km ?? DEFAULT_KM))
  const [first, setFirst] = React.useState(field(search.from))
  const [last, setLast] = React.useState(field(search.to))
  const [fault, setFault] = React.useState<string | null>(null)
  const id = React.useId()

  const submit = (e: React.FormEvent) => {
    e.preventDefault()
    const point = parsePoint(at)
    const radius = Number(km)
    // A field holds whole minutes: one that wasn't touched keeps the seconds it came with.
    const timeOf = (text: string, was?: string) =>
      was && text === field(was) ? Date.parse(was) : fromField(text, utc)
    const from = timeOf(first, search.from)
    const to = timeOf(last, search.to)
    const wrong = !point.ok
      ? point.error
      : !(radius >= 0.001 && radius <= MAX_KM)
        ? `Choose a distance of at most ${MAX_KM} km.`
        : windowFault(from, to, Date.now())
    setFault(wrong)
    if (wrong) return
    onSearch({
      at: at.trim(),
      km: radius,
      from: new Date(from!).toISOString(),
      to: new Date(to!).toISOString(),
      // The name is of the place it came with.
      ...(search.name && at === search.at ? { name: search.name } : {}),
    })
  }

  return (
    <form
      aria-label="Place and time"
      onSubmit={submit}
      className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
    >
      <div className="flex flex-wrap items-end gap-3">
        <Field className="w-auto min-w-0 flex-[2_1_16rem]">
          <FieldLabel htmlFor={`${id}-at`}>Latitude, longitude</FieldLabel>
          <div className="flex gap-2">
            <Input
              id={`${id}-at`}
              value={at}
              placeholder="48.85837, 2.29448"
              onChange={(e) => onAtChange(e.target.value)}
            />
            <Button
              type="button"
              variant="outline"
              aria-pressed={picking}
              onClick={() => onPickingChange(!picking)}
            >
              <CrosshairIcon />
              {picking ? "Click the map" : "Choose on the map"}
            </Button>
          </div>
        </Field>
        <Field className="w-28">
          <FieldLabel htmlFor={`${id}-km`}>Within (km)</FieldLabel>
          <Input
            id={`${id}-km`}
            type="number"
            step="any"
            min={0.001}
            max={MAX_KM}
            value={km}
            onChange={(e) => setKm(e.target.value)}
          />
        </Field>
        <Field className="w-56">
          <FieldLabel htmlFor={`${id}-from`}>
            From{utc ? " (UTC)" : ""}
          </FieldLabel>
          <Input
            id={`${id}-from`}
            type="datetime-local"
            className="dark:[color-scheme:dark]"
            value={first}
            onChange={(e) => setFirst(e.target.value)}
          />
        </Field>
        <Field className="w-56">
          <FieldLabel htmlFor={`${id}-to`}>To{utc ? " (UTC)" : ""}</FieldLabel>
          <Input
            id={`${id}-to`}
            type="datetime-local"
            className="dark:[color-scheme:dark]"
            value={last}
            onChange={(e) => setLast(e.target.value)}
          />
        </Field>
        <Button type="submit">Search</Button>
      </div>
      {fault ? (
        <p role="alert" className="text-sm text-destructive">
          {fault}
        </p>
      ) : null}
    </form>
  )
}
