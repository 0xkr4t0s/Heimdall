import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { BellIcon, BellRingIcon } from "lucide-react"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  deleteAreaAlertMutation,
  listAreaAlertsOptions,
  listAreaAlertsQueryKey,
  setAreaAlertMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AoiOut, AreaAlertIn, AreaAlertOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field"
import { SEVERITY } from "@/features/monitors/model"

// What the operator is told about an area (GEO-007): a bell in its row, and the form behind it.

const SELECT =
  "h-9 rounded-md border border-input bg-transparent px-2.5 text-base"

/** Told when nothing is said otherwise. A ship in port is stored every 10 minutes, so dark is longer. */
const FIRST: Required<AreaAlertIn> = {
  aircraft: true,
  vessels: true,
  who: "watched",
  enter: true,
  leave: true,
  dark_min: 60,
  loiter_min: null,
  severity: "info",
}

const DARK = [30, 60, 120, 360, 1440]
const LOITER = [20, 30, 60, 120, 360]

function minutesText(minutes: number): string {
  const [n, unit] =
    minutes % 60 === 0 ? [minutes / 60, "hour"] : [minutes, "minute"]
  return `${n} ${unit}${n === 1 ? "" : "s"}`
}

export function AreaAlerts({ area }: { area: AoiOut }) {
  const [open, setOpen] = React.useState(false)
  const alerts = useQuery(listAreaAlertsOptions())
  const set = alerts.data?.items.find((a) => a.aoi_id === area.id)
  const Icon = set ? BellRingIcon : BellIcon
  return (
    <>
      <Button
        size="icon-xs"
        variant="ghost"
        aria-label={`Alerts for ${area.name}: ${set ? "on" : "off"}`}
        title={
          set
            ? "Alerts are on"
            : "Be told what happens here, such as who enters"
        }
        disabled={!alerts.data}
        onClick={() => setOpen(true)}
        className={set ? "text-accent-foreground" : "text-muted-foreground"}
      >
        <Icon />
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-md">
          <AlertsForm area={area} set={set} onDone={() => setOpen(false)} />
        </DialogContent>
      </Dialog>
    </>
  )
}

function AlertsForm({
  area,
  set,
  onDone,
}: {
  area: AoiOut
  set: AreaAlertOut | undefined
  onDone: () => void
}) {
  const id = React.useId()
  const queryClient = useQueryClient()
  const [wants, setWants] = React.useState<Required<AreaAlertIn>>(() => {
    if (!set) return FIRST
    const { aircraft, vessels, who, enter, leave } = set
    const { dark_min, loiter_min, severity } = set
    return {
      ...{ aircraft, vessels, who, enter, leave },
      ...{ dark_min, loiter_min, severity },
    }
  })
  const change = (part: Partial<AreaAlertIn>) =>
    setWants((all) => ({ ...all, ...part }))
  const done = (said: string) => ({
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: listAreaAlertsQueryKey() })
      toast.success(said)
      onDone()
    },
  })
  const path = { aoi_id: area.id }
  const save = useMutation({
    ...setAreaAlertMutation(),
    ...done(`Alerts are on for ${area.name}`),
  })
  const remove = useMutation({
    ...deleteAreaAlertMutation(),
    ...done(`Alerts are off for ${area.name}`),
  })
  const error = save.error ?? remove.error
  const fields = error instanceof ApiError ? error.fieldErrors() : {}
  const kinds = wants.aircraft || wants.vessels
  const events =
    wants.enter ||
    wants.leave ||
    wants.dark_min !== null ||
    wants.loiter_min !== null
  return (
    <form
      className="flex flex-col gap-5"
      onSubmit={(e) => {
        e.preventDefault()
        save.mutate({ path, body: wants })
      }}
    >
      <DialogHeader>
        <DialogTitle>Alerts for {area.name}</DialogTitle>
        <DialogDescription>
          Heimdall looks at the area every minute, while the collector runs.
        </DialogDescription>
      </DialogHeader>
      {area.active ? null : (
        <p className="text-text-secondary">
          The area is switched off, so nothing is told until it is on again.
        </p>
      )}
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-2 font-medium">Of</legend>
        <Check
          label="Aircraft"
          checked={wants.aircraft}
          onChange={(aircraft) => change({ aircraft })}
        />
        <Check
          label="Ships"
          checked={wants.vessels}
          onChange={(vessels) => change({ vessels })}
        />
        <select
          aria-label="Which ones"
          value={wants.who}
          onChange={(e) =>
            change({ who: e.target.value as AreaAlertOut["who"] })
          }
          className={SELECT}
        >
          <option value="watched">Only the ones you watch</option>
          <option value="any">Every one</option>
        </select>
        {wants.who === "any" ? (
          <p className="text-sm text-muted-foreground">
            In a busy area that can be an alert every minute.
          </p>
        ) : null}
      </fieldset>
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-2 font-medium">Tell me when one</legend>
        <Check
          label="enters"
          checked={wants.enter}
          onChange={(enter) => change({ enter })}
        />
        <Check
          label="leaves"
          checked={wants.leave}
          onChange={(leave) => change({ leave })}
        />
        <Timed
          label="goes dark"
          about="after not being heard for"
          choices={DARK}
          first={60}
          value={wants.dark_min}
          onChange={(dark_min) => change({ dark_min })}
        />
        <Timed
          label="loiters"
          about="about one place for"
          choices={LOITER}
          first={60}
          value={wants.loiter_min}
          onChange={(loiter_min) => change({ loiter_min })}
        />
        {wants.loiter_min !== null && wants.who === "watched" ? (
          <p className="text-sm text-muted-foreground">
            Loitering is told of every one, also those you don't watch.
          </p>
        ) : null}
      </fieldset>
      <Field>
        <FieldLabel htmlFor={`${id}-severity`}>Importance</FieldLabel>
        <select
          id={`${id}-severity`}
          value={wants.severity}
          onChange={(e) =>
            change({ severity: e.target.value as AreaAlertOut["severity"] })
          }
          className={SELECT}
        >
          {Object.entries(SEVERITY).map(([value, label]) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </select>
        <FieldDescription>
          The alerts are on the Monitors screen, and go to your webhook if one
          is set.
        </FieldDescription>
      </Field>
      {error ? (
        <p role="alert" className="text-destructive">
          {Object.values(fields)[0] ?? errorMessage(error)}
        </p>
      ) : null}
      <DialogFooter>
        {set ? (
          <Button
            type="button"
            variant="outline"
            disabled={remove.isPending}
            onClick={() => remove.mutate({ path })}
          >
            Turn off
          </Button>
        ) : null}
        <Button type="submit" disabled={!kinds || !events || save.isPending}>
          {set ? "Save" : "Turn on"}
        </Button>
      </DialogFooter>
    </form>
  )
}

function Check({
  label,
  checked,
  onChange,
}: {
  label: string
  checked: boolean
  onChange: (checked: boolean) => void
}) {
  return (
    <label className="flex items-center gap-2">
      <input
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
        className="size-4 accent-primary"
      />
      {label}
    </label>
  )
}

/** Something told after a time, or not at all. */
function Timed({
  label,
  about,
  choices,
  first,
  value,
  onChange,
}: {
  label: string
  about: string
  choices: number[]
  first: number
  value: number | null
  onChange: (minutes: number | null) => void
}) {
  const offered =
    value === null || choices.includes(value)
      ? choices
      : [...choices, value].sort((a, b) => a - b)
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Check
        label={label}
        checked={value !== null}
        onChange={(on) => onChange(on ? first : null)}
      />
      {value !== null ? (
        <>
          <span>{about}</span>
          <select
            aria-label={`${label}: ${about}`}
            value={value}
            onChange={(e) => onChange(Number(e.target.value))}
            className="h-8 rounded-md border border-input bg-transparent px-2"
          >
            {offered.map((minutes) => (
              <option key={minutes} value={minutes}>
                {minutesText(minutes)}
              </option>
            ))}
          </select>
        </>
      ) : null}
    </div>
  )
}
