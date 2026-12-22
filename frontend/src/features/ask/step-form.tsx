import * as React from "react"

import type { QuestionStep } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { fieldsOf, formOf, fromForm, type Json } from "./model"

const TYPE = {
  text: "text",
  date: "date",
  number: "number",
  time: "datetime-local",
} as const

/** Changes a search that has no screen to change it on. */
export function StepForm({
  step,
  busy,
  onCancel,
  onRun,
}: {
  step: QuestionStep
  busy: boolean
  onCancel: () => void
  onRun: (input: Json) => void
}) {
  const id = React.useId()
  const before = formOf(step)
  const [form, setForm] = React.useState(before)
  const changed = Object.keys(before).some((k) => form[k].trim() !== before[k])
  return (
    <form
      className="flex flex-col gap-3 rounded-lg border bg-muted p-3"
      onSubmit={(e) => {
        e.preventDefault()
        if (changed && !busy) onRun(fromForm(step, form))
      }}
    >
      <div className="grid gap-3 sm:grid-cols-2">
        {fieldsOf(step).map(({ key, label, kind, required }, n) => (
          <Field key={key}>
            <FieldLabel htmlFor={`${id}${key}`}>{label}</FieldLabel>
            <Input
              id={`${id}${key}`}
              type={TYPE[kind]}
              step={kind === "number" ? "any" : undefined}
              required={required}
              autoFocus={n === 0}
              value={form[key]}
              onChange={(e) => {
                const { value } = e.target
                setForm((all) => ({ ...all, [key]: value }))
              }}
            />
          </Field>
        ))}
      </div>
      <div className="flex flex-wrap gap-2">
        <Button type="submit" size="sm" disabled={!changed || busy}>
          {busy ? <Spinner /> : null}
          Answer with this search
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
