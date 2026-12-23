import * as React from "react"

import {
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import {
  EvidencePicker,
  type EvidenceKind,
} from "@/features/evidence/evidence-picker"

// A form for an adapter's pydantic input model (its JSON Schema). Covers the primitive field types
// adapters use, lists of them, and a file of the case, which is picked: a form never asks for a hash
// to be typed (UI-011). Adapters needing more (frame selection) get dedicated screens.

type JsonSchema = {
  type?: string
  format?: string
  title?: string
  description?: string
  default?: unknown
  enum?: unknown[]
  anyOf?: JsonSchema[]
  items?: JsonSchema
  minimum?: number
  maximum?: number
  maxLength?: number
  pattern?: string
  properties?: Record<string, JsonSchema>
  required?: string[]
}

export type FormValues = Record<string, unknown>

type FieldSpec = {
  name: string
  label: string
  description?: string
  kind:
    | "string"
    | "text"
    | "date"
    | "integer"
    | "number"
    | "boolean"
    | "enum"
    | "list"
    | "numbers"
    /** A file of the case, by its hash. */
    | "evidence"
    /** A shape this form has no control for. */
    | "other"
  options: string[]
  required: boolean
  nullable: boolean
  min?: number
  max?: number
}

const HASH = "^[0-9a-f]{64}$"

/** The files a field takes, from its name (`image_sha256`); any file where that doesn't say. */
function kindsOf(name: string): EvidenceKind[] {
  if (/^(image|before|after)_/.test(name)) return ["image"]
  if (name.startsWith("video_")) return ["video"]
  if (name.startsWith("media_")) return ["image", "video", "audio"]
  return []
}

/** A field that is picked says what to pick, not that its value is a hash. */
const withoutHash = (text: string) => {
  const rest = text
    .replace(/^SHA-?256 of /i, "")
    .replace(/\s*\(?\bSHA-?256\b\)?/gi, "")
    .trim()
  return rest && rest[0].toUpperCase() + rest.slice(1)
}

function fieldSpec(
  name: string,
  schema: JsonSchema,
  required: boolean
): FieldSpec {
  const variants = schema.anyOf ?? [schema]
  const nullable = variants.some((v) => v.type === "null")
  const main = variants.find((v) => v.type !== "null") ?? schema
  const options = (main.enum ?? []).map(String)
  let kind: FieldSpec["kind"] = "string"
  if (options.length) kind = "enum"
  else if (main.type === "integer") kind = "integer"
  else if (main.type === "number") kind = "number"
  else if (main.type === "boolean") kind = "boolean"
  else if (main.type === "array")
    kind =
      main.items?.type === "number" || main.items?.type === "integer"
        ? "numbers"
        : main.items?.type === "string"
          ? "list"
          : "other"
  else if (main.type === "object") kind = "other"
  else if (main.pattern === HASH || name.endsWith("sha256")) kind = "evidence"
  else if (main.format === "date") kind = "date"
  else if ((main.maxLength ?? 0) > 200) kind = "text"
  return {
    name,
    label:
      kind === "evidence"
        ? withoutHash(schema.title ?? "") || "File"
        : (schema.title ?? name),
    description:
      kind === "evidence"
        ? withoutHash(schema.description ?? "")
        : schema.description,
    kind,
    options,
    required,
    nullable,
    min: main.minimum,
    max: main.maximum,
  }
}

export function fieldsOf(schema: Record<string, unknown>): FieldSpec[] {
  const s = schema as JsonSchema
  const required = new Set(s.required ?? [])
  return Object.entries(s.properties ?? {})
    .map(([name, prop]) => fieldSpec(name, prop, required.has(name)))
    .filter((f) => f.kind !== "other" || f.required)
}

export function defaultsOf(schema: Record<string, unknown>): FormValues {
  const s = schema as JsonSchema
  const out: FormValues = {}
  for (const [name, prop] of Object.entries(s.properties ?? {})) {
    if (prop.default !== undefined && prop.default !== null)
      out[name] = prop.default
  }
  return out
}

export function SchemaForm({
  caseId,
  schema,
  values,
  errors,
  onChange,
}: {
  /** Whose files a field that takes one offers. */
  caseId: string
  schema: Record<string, unknown>
  values: FormValues
  errors: Record<string, string>
  onChange: (values: FormValues) => void
}) {
  const set = (name: string, value: unknown) => {
    const next = { ...values }
    if (value === "" || value === undefined) delete next[name]
    else next[name] = value
    onChange(next)
  }
  return (
    <div className="flex flex-col gap-4">
      {fieldsOf(schema).map((f) => {
        const id = `input-${f.name}`
        const value = values[f.name]
        const label = (
          <FieldLabel htmlFor={id}>
            {f.label}
            {f.required ? null : (
              <span className="font-normal text-muted-foreground">
                (optional)
              </span>
            )}
          </FieldLabel>
        )
        let control: React.ReactNode
        if (f.kind === "boolean") {
          return (
            <Field key={f.name} orientation="horizontal">
              <Switch
                id={id}
                checked={Boolean(value)}
                onCheckedChange={(checked) => set(f.name, checked)}
              />
              {label}
            </Field>
          )
        } else if (f.kind === "enum") {
          control = (
            <select
              id={id}
              value={value === undefined ? "" : String(value)}
              onChange={(e) => set(f.name, e.target.value)}
              className="h-9 rounded-md border border-input bg-transparent px-2.5 text-base"
            >
              {f.nullable || !f.required ? (
                <option value="">None</option>
              ) : null}
              {f.options.map((o) => (
                <option key={o} value={o}>
                  {o}
                </option>
              ))}
            </select>
          )
        } else if (f.kind === "integer" || f.kind === "number") {
          control = (
            <Input
              id={id}
              type="number"
              min={f.min}
              max={f.max}
              step={f.kind === "integer" ? 1 : "any"}
              value={value === undefined ? "" : String(value)}
              onChange={(e) =>
                set(
                  f.name,
                  e.target.value === "" ? undefined : Number(e.target.value)
                )
              }
            />
          )
        } else if (f.kind === "text") {
          control = (
            <Textarea
              id={id}
              rows={3}
              value={String(value ?? "")}
              onChange={(e) => set(f.name, e.target.value)}
            />
          )
        } else if (f.kind === "evidence") {
          control = (
            <EvidencePicker
              id={id}
              label={f.label}
              caseId={caseId}
              kinds={kindsOf(f.name)}
              value={typeof value === "string" ? value : undefined}
              onChange={(sha256) => set(f.name, sha256)}
            />
          )
        } else if (f.kind === "list" || f.kind === "numbers") {
          control = (
            <ListInput
              id={id}
              numbers={f.kind === "numbers"}
              value={value}
              onChange={(items) => set(f.name, items)}
            />
          )
        } else {
          control = (
            <Input
              id={id}
              type={f.kind === "date" ? "date" : undefined}
              value={String(value ?? "")}
              onChange={(e) => set(f.name, e.target.value)}
            />
          )
        }
        return (
          <Field key={f.name} data-invalid={Boolean(errors[f.name])}>
            {label}
            {control}
            {f.description ? (
              <FieldDescription>{f.description}</FieldDescription>
            ) : null}
            {errors[f.name] ? <FieldError>{errors[f.name]}</FieldError> : null}
          </Field>
        )
      })}
    </div>
  )
}

/** The items of a list as they were typed, separated by commas; undefined for none. What isn't a
 * number stays text, so that the adapter's own message names it. */
function parseList(text: string, numbers: boolean): unknown[] | undefined {
  const items = text
    .split(",")
    .map((item) => item.trim())
    .filter(Boolean)
  if (!items.length) return undefined
  if (!numbers) return items
  return items.map((item) => (Number.isNaN(Number(item)) ? item : Number(item)))
}

/** A list in one text field. It keeps the text itself: `13.4, ` is not yet two items. */
function ListInput({
  id,
  numbers,
  value,
  onChange,
}: {
  id: string
  numbers: boolean
  value: unknown
  onChange: (items: unknown[] | undefined) => void
}) {
  const [text, setText] = React.useState(() =>
    Array.isArray(value) ? value.join(", ") : ""
  )
  return (
    <Input
      id={id}
      value={text}
      placeholder="Separate with commas"
      onChange={(e) => {
        setText(e.target.value)
        onChange(parseList(e.target.value, numbers))
      }}
    />
  )
}
