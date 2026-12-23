import * as React from "react"
import { Link } from "@tanstack/react-router"

import { Time } from "@/components/time"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { evidenceUrl } from "@/features/search/model"
import { formatDate, shortHash } from "@/lib/format"

// What the result views share (UI-012). A kind of result is shown as a card, one per result, or as
// the rows of one table.

type Shown<T> = (data: T, caseId: string) => React.ReactNode

export type Column<T> = {
  head: string
  /** A column with nothing in any row is left out. */
  cell: Shown<T>
}

export type View =
  | { as: "card"; show: Shown<never> }
  | { as: "table"; one: string; many: string; columns: Column<never>[] }

export const card = <T,>(show: Shown<T>): View => ({
  as: "card",
  show: show as Shown<never>,
})

export const table = <T,>(
  one: string,
  many: string,
  columns: Column<T>[]
): View => ({ as: "table", one, many, columns: columns as Column<never>[] })

export const LINK =
  "wrap-anywhere text-accent-foreground underline-offset-2 hover:underline"

export function join(parts: (string | number | null | undefined | false)[]) {
  return parts.filter((p) => p != null && p !== false && p !== "").join(" · ")
}

export const count = (n: number, one: string, many = `${one}s`) =>
  `${n.toLocaleString("en")} ${n === 1 ? one : many}`

export function Row({
  label,
  children,
}: {
  label: string
  children: React.ReactNode
}) {
  return (
    <div className="grid grid-cols-[7rem_1fr] gap-2">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0 wrap-anywhere">{children}</dd>
    </div>
  )
}

/** Label and value lines; a line without a value is left out. */
export function Rows({ rows }: { rows: [string, React.ReactNode][] }) {
  const known = rows.filter(([, value]) => !isEmpty(value))
  return known.length ? (
    <dl className="flex flex-col gap-1">
      {known.map(([label, value]) => (
        <Row key={label} label={label}>
          {value}
        </Row>
      ))}
    </dl>
  ) : null
}

export const isEmpty = (value: React.ReactNode) =>
  value == null || value === false || value === ""

export function Muted({ children }: { children: React.ReactNode }) {
  return <div className="text-muted-foreground">{children}</div>
}

export function Outside({
  href,
  children,
}: {
  href: string
  children: string
}) {
  return (
    <a href={href} target="_blank" rel="noreferrer noopener" className={LINK}>
      {children}
    </a>
  )
}

/** The evidence item a result rests on. */
export function EvidenceLink({
  sha256,
  caseId,
  children,
}: {
  sha256: string | null | undefined
  caseId: string
  children?: React.ReactNode
}) {
  if (!sha256) return null
  return (
    <Link
      to="/cases/$caseId/evidence"
      params={{ caseId }}
      search={{ sha: sha256 }}
      title={sha256}
      className={LINK}
    >
      {children ?? (
        <span className="font-mono whitespace-nowrap">{shortHash(sha256)}</span>
      )}
    </Link>
  )
}

/** A picture of the case, from this origin; it opens its evidence item. */
export function Picture({
  sha256,
  caseId,
  alt,
  large,
}: {
  sha256: string
  caseId: string
  alt: string
  large?: boolean
}) {
  return (
    <Link
      to="/cases/$caseId/evidence"
      params={{ caseId }}
      search={{ sha: sha256 }}
      title="Open the evidence item"
      className="block w-fit max-w-full"
    >
      <img
        src={evidenceUrl(sha256, caseId)}
        alt={alt}
        loading="lazy"
        className={
          large
            ? "max-h-72 max-w-full rounded-lg bg-media object-contain"
            : "h-16 max-w-40 rounded-md bg-media object-contain"
        }
      />
    </Link>
  )
}

const DAY = /^\d{4}-\d{2}-\d{2}$/
const ZONE = /(Z|[+-]\d{2}:?\d{2})$/

/** A time as a source gave it. One without a zone is UTC in every tool; what is no time is shown as
 * it came. */
export function When({ at }: { at: string | null | undefined }) {
  if (!at) return null
  if (DAY.test(at)) return <>{at}</>
  const iso = at.includes("T") && !ZONE.test(at) ? `${at}Z` : at
  return Number.isNaN(Date.parse(iso)) ? <>{at}</> : <Time value={iso} />
}

/** From one time to another; an open end is said. */
export function Between({
  from,
  to,
}: {
  from: string | null | undefined
  to: string | null | undefined
}) {
  if (from && from === to) return <When at={from} />
  if (!from)
    return to ? (
      <>
        until <When at={to} />
      </>
    ) : null
  return (
    <>
      <When at={from} />
      {to ? (
        <>
          {" "}
          to <When at={to} />
        </>
      ) : (
        " or later"
      )}
    </>
  )
}

export const dayOf = (at: string | null | undefined) =>
  !at ? "" : Number.isNaN(Date.parse(at)) ? at : formatDate(at)

export const position = (lat: number, lon: number) =>
  `${lat.toFixed(5)}, ${lon.toFixed(5)}`

/** `vegetation_fire` as `Vegetation fire`. */
export function words(name: string) {
  const text = name.replaceAll("_", " ")
  return text.charAt(0).toUpperCase() + text.slice(1)
}

export const percent = (share: number) => `${Math.round(share * 100)}%`

/** Lines under a word that opens them, for what matters less. */
export function More({
  title,
  lines,
}: {
  title: string
  lines: React.ReactNode[]
}) {
  if (!lines.length) return null
  return (
    <details className="text-muted-foreground">
      <summary className="cursor-pointer">{title}</summary>
      <ul className="mt-1 flex list-disc flex-col gap-0.5 pl-5">
        {lines.map((line, i) => (
          <li key={i} className="wrap-anywhere">
            {line}
          </li>
        ))}
      </ul>
    </details>
  )
}

export function ResultTable({
  view,
  rows,
  caseId,
}: {
  view: Extract<View, { as: "table" }>
  rows: { id: string; data: unknown }[]
  caseId: string
}) {
  const cells = rows.map((r) =>
    view.columns.map((c) => c.cell(r.data as never, caseId))
  )
  const used = view.columns
    .map((c, i) => ({ head: c.head, i }))
    .filter(({ i }) => cells.some((row) => !isEmpty(row[i])))
  return (
    <Table
      aria-label={rows.length === 1 ? view.one : view.many}
      className="text-sm"
    >
      <TableHeader>
        <TableRow>
          {used.map(({ head, i }) => (
            <TableHead key={i} className="h-8 text-muted-foreground">
              {head}
            </TableHead>
          ))}
        </TableRow>
      </TableHeader>
      <TableBody>
        {cells.map((row, n) => (
          <TableRow key={rows[n].id}>
            {used.map(({ i }) => (
              <TableCell
                key={i}
                className="max-w-96 min-w-20 align-top wrap-anywhere whitespace-normal"
              >
                {row[i]}
              </TableCell>
            ))}
          </TableRow>
        ))}
      </TableBody>
    </Table>
  )
}

/** The result as the tool wrote it, one click away on every kind. */
export function AsJson({ value }: { value: unknown }) {
  const [open, setOpen] = React.useState(false)
  return (
    <div className="flex flex-col gap-1.5">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className="w-fit text-xs text-muted-foreground underline-offset-2 hover:text-foreground hover:underline"
      >
        {open ? "Hide JSON" : "Show JSON"}
      </button>
      {open ? (
        <pre className="max-h-96 overflow-auto rounded-md bg-muted p-2.5 font-mono text-xs wrap-anywhere whitespace-pre-wrap">
          {JSON.stringify(value, null, 2)}
        </pre>
      ) : null}
    </div>
  )
}

const isPlain = (value: unknown) =>
  value === null || ["string", "number", "boolean"].includes(typeof value)

function plainText(value: unknown): string {
  if (value === true) return "Yes"
  if (value === false) return "No"
  return value == null ? "" : String(value)
}

/** The fields of a result of no known kind, by their own names. Lists and objects stay in the
 * JSON. */
export function Fields({ data }: { data: unknown }) {
  if (typeof data !== "object" || data === null)
    return <p className="wrap-anywhere">{plainText(data)}</p>
  const rows = Object.entries(data).map(([name, value]): [string, string] => [
    words(name),
    isPlain(value)
      ? plainText(value)
      : Array.isArray(value)
        ? value.every(isPlain)
          ? value.map(plainText).join(", ")
          : count(value.length, "item")
        : "",
  ])
  return rows.some(([, value]) => value) ? (
    <Rows rows={rows} />
  ) : (
    <Muted>Nothing to list.</Muted>
  )
}
