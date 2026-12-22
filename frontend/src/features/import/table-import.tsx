import * as React from "react"
import {
  keepPreviousData,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { Undo2Icon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createTableMappingMutation,
  deleteTableMappingMutation,
  importTableMutation,
  previewTableMutation,
  updateTableMappingMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import { readTable } from "@/api/gen/sdk.gen"
import type {
  CaseOut,
  ImportOut,
  TableMapIn,
  TableMapping,
  TableOut,
  TableReading,
} from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { useVocabulary } from "@/features/explore/use-words"
import { AskAi } from "./ask-ai"
import { Labelled, More, Select, SourceField } from "./field"
import {
  count,
  ENCODINGS,
  isComplete,
  mappingOf,
  Model,
  placedErrors,
  questionsOf,
  SEPARATORS,
  startOf,
  type Start,
} from "./model"
import { PreviewView } from "./preview"
import { Questions } from "./questions"
import { Imported, useImported } from "./result"
import { SheetView } from "./sheet"
import { Things } from "./things"

const readKey = (caseId: string, sha256: string) =>
  ["import-table", caseId, sha256] as const

// GRAPH-009: a spreadsheet of the case, its columns mapped beside it, previewed and loaded.
export function TableImport({
  kase,
  sha256,
}: {
  kase: CaseOut
  sha256: string
}) {
  const [reading, setReading] = React.useState<TableReading>({})
  const vocabulary = useVocabulary()
  const table = useQuery({
    queryKey: [...readKey(kase.id, sha256), reading],
    queryFn: async ({ signal }) =>
      (
        await readTable({
          path: { case_id: kase.id },
          body: { evidence_sha256: sha256, reading },
          signal,
          throwOnError: true,
        })
      ).data,
    placeholderData: keepPreviousData,
    // Reading again is slow and would move the form under the operator; the file never changes.
    staleTime: Infinity,
  })
  const [last, setLast] = React.useState<TableOut>()
  if (table.data && table.data !== last) setLast(table.data)
  const shown = table.data ?? last
  const model = React.useMemo(
    () => new Model(vocabulary.data),
    [vocabulary.data]
  )
  const error = table.error ?? vocabulary.error
  if (!shown || !vocabulary.data)
    return error ? (
      <p role="alert" className="text-destructive">
        {errorMessage(error)}
      </p>
    ) : (
      <div className="flex flex-col gap-3" aria-label="Reading the file">
        <Skeleton className="h-9 w-full" />
        <Skeleton className="h-72 w-full" />
      </div>
    )
  return (
    <MappingForm
      // Other columns need another mapping.
      key={JSON.stringify(shown.columns.map((c) => c.name))}
      kase={kase}
      table={shown}
      model={model}
      stale={table.isFetching || table.isError}
    >
      <ReadingBar
        table={shown}
        asked={reading}
        busy={table.isFetching}
        onChange={setReading}
      />
      {table.isError ? (
        <p role="alert" className="text-destructive">
          {errorMessage(table.error)}
        </p>
      ) : null}
      {shown.notes.length ? (
        <ul className="flex flex-col gap-1 text-sm text-text-secondary">
          {shown.notes.map((note, i) => (
            <li key={i}>
              {note.line ? `Row ${note.line}: ` : ""}
              {note.message}
            </li>
          ))}
        </ul>
      ) : null}
    </MappingForm>
  )
}

/** How the file is read, where the rules got it wrong. */
function ReadingBar({
  table,
  asked,
  busy,
  onChange,
}: {
  table: TableOut
  asked: TableReading
  busy: boolean
  onChange: (next: TableReading) => void
}) {
  const now = table.reading
  const text = table.format === "csv"
  const header = String(now.header_row ?? 0)
  const encodings = ENCODINGS.some(
    ([v]) => v.toLowerCase() === now.encoding?.toLowerCase()
  )
    ? ENCODINGS
    : [[now.encoding ?? "", now.encoding ?? ""], ...ENCODINGS]
  const separators = SEPARATORS.some(([v]) => v === now.separator)
    ? SEPARATORS
    : [[now.separator ?? "", now.separator ?? ""], ...SEPARATORS]
  return (
    <div className="flex flex-wrap items-end gap-3">
      {table.sheets.length > 1 ? (
        <Labelled label="Sheet">
          <Select
            value={now.sheet ?? ""}
            // Another sheet has a header of its own.
            onChange={(e) => onChange({ sheet: e.target.value })}
          >
            {table.sheets.map((s) => (
              <option key={s.name} value={s.name}>
                {s.name}
                {s.hidden ? " (hidden)" : ""}
              </option>
            ))}
          </Select>
        </Labelled>
      ) : null}
      <Labelled label="Row with the column names">
        <HeaderRow
          key={header}
          value={header}
          onChange={(header_row) => onChange({ ...asked, header_row })}
        />
      </Labelled>
      {text ? (
        <>
          <Labelled label="Between the columns">
            <Select
              value={now.separator ?? ""}
              onChange={(e) =>
                onChange({
                  ...asked,
                  separator: e.target.value,
                  header_row: null,
                })
              }
            >
              {separators.map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </Select>
          </Labelled>
          <Labelled label="Characters">
            <Select
              value={
                encodings.find(
                  ([v]) => v.toLowerCase() === now.encoding?.toLowerCase()
                )?.[0] ?? ""
              }
              onChange={(e) => onChange({ ...asked, encoding: e.target.value })}
            >
              {encodings.map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </Select>
          </Labelled>
        </>
      ) : null}
      <p className="flex h-8 items-center gap-2 text-sm text-muted-foreground">
        {busy ? <Spinner /> : null}
        {count(table.rows, "row")}, {count(table.columns.length, "column")}
      </p>
    </div>
  )
}

/** Takes a number when it is finished, so that "12" isn't first read as 1. */
function HeaderRow({
  value,
  onChange,
}: {
  value: string
  onChange: (row: number) => void
}) {
  const [text, setText] = React.useState(value)
  const done = () => {
    const row = Number(text)
    if (text.trim() && Number.isInteger(row) && row >= 0) {
      if (text !== value) onChange(row)
    } else setText(value)
  }
  return (
    <Input
      inputMode="numeric"
      value={text}
      title="0 when no row names the columns"
      onChange={(e) => setText(e.target.value)}
      onBlur={done}
      onKeyDown={(e) => {
        if (e.key === "Enter") done()
      }}
      className="w-24"
    />
  )
}

type Form = { mapping: TableMapping; start: Start }

function MappingForm({
  kase,
  table,
  model,
  stale,
  children,
}: {
  kase: CaseOut
  table: TableOut
  model: Model
  /** Another reading of the file is on its way, or failed. */
  stale: boolean
  /** How the file is read. */
  children: React.ReactNode
}) {
  const [form, setForm] = React.useState<Form>(() => {
    const start = startOf(table)
    return { start, mapping: mappingOf(table, start) }
  })
  const [past, setPast] = React.useState<Form[]>([])
  const [source, setSource] = React.useState("")
  const [done, setDone] = React.useState<ImportOut>()
  const imported = useImported(kase.id)
  const change = (next: Partial<Form>) => {
    setPast((all) => [...all.slice(-49), form])
    setForm({ ...form, ...next })
  }
  const setMapping = (mapping: TableMapping) => change({ mapping })
  const { mapping, start } = form

  const body: TableMapIn = {
    evidence_sha256: table.evidence_sha256,
    // As it was read, so that nothing is worked out anew.
    reading: table.reading,
    mapping,
    source: source.trim() || null,
  }
  const path = { case_id: kase.id }
  const now = JSON.stringify(body)
  const same = (sent: { body: TableMapIn } | undefined) =>
    sent !== undefined && JSON.stringify(sent.body) === now
  const preview = useMutation(previewTableMutation())
  const load = useMutation({
    ...importTableMutation(),
    onSuccess: (result) => {
      setDone(result)
      imported()
    },
  })
  const previewed = preview.data && same(preview.variables) && preview.data
  const failed = [load, preview].find((m) => m.isError && same(m.variables))
  const errors = placedErrors(failed?.error)
  const archived = kase.status === "archived"
  const ready = isComplete(mapping) && !stale && !archived
  const questions = questionsOf(table, mapping, model)

  const saved = table.saved.find((s) => start === `saved:${s.id}`)

  if (done)
    return (
      <Imported done={done} onUndone={setDone}>
        <Button
          variant="outline"
          size="sm"
          onClick={() => {
            setDone(undefined)
            preview.reset()
            load.reset()
          }}
        >
          Back to the columns
        </Button>
      </Imported>
    )

  return (
    <div className="flex flex-col gap-4">
      {children}
      <div className="flex flex-wrap items-end gap-3">
        <Labelled label="Start from">
          <Select
            value={start}
            onChange={(e) => {
              const next = e.target.value as Start
              change({ start: next, mapping: mappingOf(table, next) })
            }}
          >
            {table.saved.map((s) => (
              <option key={s.id} value={`saved:${s.id}`}>
                {s.name}
              </option>
            ))}
            {table.proposed ? (
              <option value="names">The column names</option>
            ) : null}
            {start === "ai" || (start.startsWith("saved:") && !saved) ? (
              <option value={start} disabled>
                {start === "ai" ? "What AI proposed" : "A deleted one"}
              </option>
            ) : null}
            <option value="empty">Nothing</option>
          </Select>
        </Labelled>
        <Button
          variant="ghost"
          disabled={!past.length}
          onClick={() => {
            setForm(past[past.length - 1])
            setPast(past.slice(0, -1))
          }}
        >
          <Undo2Icon />
          Undo change
        </Button>
      </div>
      <AskAi
        kase={kase}
        table={table}
        mapping={mapping}
        disabled={stale || archived}
        onUse={(proposed) => change({ start: "ai", mapping: proposed })}
      />
      <Questions
        questions={questions}
        mapping={mapping}
        onChange={setMapping}
      />
      <div className="grid items-start gap-4 lg:grid-cols-[minmax(340px,2fr)_minmax(0,3fr)]">
        <Things
          table={table}
          mapping={mapping}
          model={model}
          errors={errors.things}
          onChange={setMapping}
        />
        <div className="flex min-w-0 flex-col gap-4 lg:sticky lg:top-4">
          <SheetView
            table={table}
            mapping={mapping}
            model={model}
            questions={questions}
            onChange={setMapping}
          />
          <SaveMapping
            key={saved?.id}
            table={table}
            mapping={mapping}
            saved={saved}
            onSaved={(id) => setForm((f) => ({ ...f, start: `saved:${id}` }))}
          />
          <More title="Several files from one source">
            <SourceField value={source} onChange={setSource} />
          </More>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-3 border-t pt-4">
        <Button
          variant={previewed ? "outline" : "default"}
          disabled={!ready || preview.isPending || load.isPending}
          onClick={() => preview.mutate({ path, body })}
        >
          {preview.isPending ? <Spinner /> : null}
          Preview
        </Button>
        <Button
          variant={previewed ? "default" : "outline"}
          disabled={
            !ready || !previewed || !previewed.statements || load.isPending
          }
          onClick={() => load.mutate({ path, body })}
        >
          {load.isPending ? <Spinner /> : null}
          {load.isPending ? "Importing…" : "Import"}
        </Button>
        <p className="text-sm text-muted-foreground">
          {archived
            ? "This case is archived, so nothing can be added to it."
            : !mapping.things.length
              ? "Say what each row is about first."
              : !isComplete(mapping)
                ? "A value doesn't say yet where it comes from."
                : previewed && !previewed.statements
                  ? "There is nothing to add."
                  : previewed
                    ? "An import can be undone in one step."
                    : "The preview shows what would be added. It changes nothing."}
        </p>
      </div>
      {failed ? (
        <div role="alert" className="text-destructive">
          <p>
            {errors.things.size
              ? "Some of this doesn't fit yet. It is marked above."
              : errorMessage(failed.error)}
          </p>
          {errors.others.map((line) => (
            <p key={line} className="text-sm">
              {line}
            </p>
          ))}
        </div>
      ) : null}
      {previewed ? (
        <PreviewView preview={previewed} mapping={mapping} model={model} />
      ) : null}
    </div>
  )
}

/** A mapping kept for the next file with the same columns. */
function SaveMapping({
  table,
  mapping,
  saved,
  onSaved,
}: {
  table: TableOut
  mapping: TableMapping
  /** The saved one the form started from. */
  saved: TableOut["saved"][number] | undefined
  onSaved: (id: string) => void
}) {
  const queryClient = useQueryClient()
  const [name, setName] = React.useState("")
  const columns = table.columns.map((c) => c.name)
  /** Every reading of a file lists the saved mappings that fit it. */
  const relist = (change: (all: TableOut["saved"]) => TableOut["saved"]) =>
    queryClient.setQueriesData<TableOut>(
      { queryKey: ["import-table"] },
      (old) =>
        // Those of files with other columns are read again when they are opened.
        old &&
        JSON.stringify(old.columns.map((c) => c.name)) ===
          JSON.stringify(columns)
          ? { ...old, saved: change(old.saved) }
          : old
    )
  const create = useMutation({
    ...createTableMappingMutation(),
    onSuccess: (kept) => {
      toast.success(`Saved as ${kept.name}`)
      setName("")
      relist((all) => [{ ...kept, same_columns: true }, ...all])
      onSaved(kept.id)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const update = useMutation({
    ...updateTableMappingMutation(),
    onSuccess: (kept) => {
      toast.success(`${kept.name} updated`)
      relist((all) =>
        all.map((s) => (s.id === kept.id ? { ...kept, same_columns: true } : s))
      )
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const remove = useMutation({
    ...deleteTableMappingMutation(),
    onSuccess: (_, { path }) => {
      toast.success("Saved columns deleted")
      relist((all) => all.filter((s) => s.id !== path.mapping_id))
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const ok = isComplete(mapping)
  const changed =
    saved && JSON.stringify(saved.mapping) !== JSON.stringify(mapping)
  return (
    <More title="Keep this for the next file">
      <p className="text-sm text-muted-foreground">
        The next file with these columns starts from what you keep here.
      </p>
      {saved ? (
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            disabled={!ok || !changed || update.isPending}
            onClick={() =>
              update.mutate({
                path: { mapping_id: saved.id },
                body: { mapping, columns },
              })
            }
          >
            Update {saved.name}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            disabled={remove.isPending}
            onClick={() => remove.mutate({ path: { mapping_id: saved.id } })}
          >
            Delete it
          </Button>
        </div>
      ) : null}
      <form
        className="flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          if (name.trim() && ok)
            create.mutate({ body: { name: name.trim(), columns, mapping } })
        }}
      >
        <Input
          aria-label="Name for these columns"
          placeholder="Name, e.g. Phone company call list"
          maxLength={200}
          value={name}
          onChange={(e) => setName(e.target.value)}
          className="min-w-0 flex-1 basis-48"
        />
        <Button
          type="submit"
          variant="outline"
          disabled={!name.trim() || !ok || create.isPending}
        >
          Keep
        </Button>
      </form>
    </More>
  )
}
