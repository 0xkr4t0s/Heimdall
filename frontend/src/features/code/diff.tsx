import * as React from "react"
import { ChevronRightIcon } from "lucide-react"

import type { CodeChangedFile } from "@/api/gen/types.gen"
import { Badge } from "@/components/ui/badge"
import { cn } from "cn"
import { AREAS, hidesSomething, rows, type Row } from "./change"
import { allVisible } from "./model"

/** A longer one starts closed, so that the page stays quick. */
const OPEN_MAX = 60_000

const KINDS = { added: "New", modified: null, deleted: "Deleted" } as const

/** One file of a change: its name, its marks, and its lines when it is open. */
export function FileDiff({ id, file }: { id: string; file: CodeChangedFile }) {
  const [open, setOpen] = React.useState(
    (file.diff?.length ?? 0) <= OPEN_MAX || file.areas.length > 0
  )
  const hidden = React.useMemo(() => hidesSomething(file.diff ?? ""), [file])
  return (
    <section
      id={id}
      aria-label={file.path}
      className="scroll-mt-4 overflow-hidden rounded-xl border bg-card"
    >
      <h3>
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          className="flex w-full flex-wrap items-center gap-2 px-4 py-2.5 text-left hover:bg-muted/50"
        >
          <ChevronRightIcon
            aria-hidden
            className={cn("size-4 shrink-0", open && "rotate-90")}
          />
          <span className="min-w-0 flex-1 basis-60 font-mono text-sm break-all">
            {allVisible(file.path)}
          </span>
          {file.areas.map((area) => (
            <Badge
              key={area}
              className="border-warning-border bg-warning-muted text-warning"
            >
              {AREAS[area].label}
            </Badge>
          ))}
          {KINDS[file.kind] ? (
            <Badge variant="outline">{KINDS[file.kind]}</Badge>
          ) : null}
          {file.executable ? <Badge variant="outline">Can be run</Badge> : null}
          <span className="font-mono text-sm tabular-nums">
            <span className="text-success">+{file.added}</span>{" "}
            <span className="text-destructive">−{file.removed}</span>
          </span>
        </button>
      </h3>
      {hidden ? (
        <p className="border-t px-4 py-2 text-warning">
          Some characters in this file don't show on a screen. They are written
          here as \u&#123;…&#125;. Look at why they are there.
        </p>
      ) : null}
      {open ? <Lines file={file} /> : null}
    </section>
  )
}

function Lines({ file }: { file: CodeChangedFile }) {
  const lines = React.useMemo(() => rows(file.diff ?? ""), [file.diff])
  if (!lines.length)
    return (
      <p className="border-t px-4 py-3 text-muted-foreground">
        {file.unshown === "binary"
          ? "This file isn't text, so it can't be shown here."
          : file.unshown === "too_large"
            ? "This difference is too large to show here."
            : file.executable
              ? "Only its rights changed: it can be run now."
              : "No line changed."}
      </p>
    )
  return (
    <div className="border-t">
      {/* Without ligatures: a review shows the characters that are there. */}
      <table className="w-full border-collapse font-mono text-xs leading-5 [font-variant-ligatures:none]">
        <tbody>
          {lines.map((row, i) => (
            <Line key={i} row={row} />
          ))}
        </tbody>
      </table>
    </div>
  )
}

const LOOKS: Record<Row["kind"], { row?: string; sign: string }> = {
  hunk: { row: "bg-muted text-muted-foreground", sign: "" },
  note: { row: "text-muted-foreground", sign: "" },
  added: { row: "bg-success-muted", sign: "+" },
  removed: { row: "bg-destructive-muted", sign: "−" },
  same: { sign: "" },
}

function Line({ row }: { row: Row }) {
  const number = "w-px px-2 text-right text-muted-foreground select-none"
  return (
    <tr className={LOOKS[row.kind].row}>
      <td className={number}>{"was" in row ? row.was : null}</td>
      <td className={number}>{"now" in row ? row.now : null}</td>
      <td className="w-px px-1 select-none">{LOOKS[row.kind].sign}</td>
      {/* Wrapped: code far to the right of a long line has to be seen too. */}
      <td className="pr-4 wrap-anywhere whitespace-pre-wrap">{row.text}</td>
    </tr>
  )
}
