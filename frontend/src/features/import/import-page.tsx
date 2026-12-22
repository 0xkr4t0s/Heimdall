import * as React from "react"
import {
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { ArrowLeftIcon, UploadIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  getEvidenceOptions,
  listEvidenceInfiniteQueryKey,
  listImportsOptions,
  uploadEvidenceMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut } from "@/api/gen/types.gen"
import { evidenceInfiniteOptions } from "@/api/infinite"
import { Segmented } from "@/components/segmented"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { formatBytes, shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import { didWhat, fileKind, undidWhat, type FileKind } from "./model"
import { UndoButton } from "./result"
import { StreamImport } from "./stream-import"
import { TableImport } from "./table-import"

const ACCEPT = ".csv,.tsv,.tab,.txt,.xlsx,.xlsm,.xls,.json,.jsonl,.ndjson,.ftm"

// GRAPH-009, GRAPH-008, GRAPH-010: load a spreadsheet or an entity stream into the case, and take it back.
export function ImportPage({
  caseId,
  sha256,
  onPick,
}: {
  caseId: string
  sha256: string | undefined
  onPick: (sha256: string | undefined) => void
}) {
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  if (kase.isError)
    return <p className="text-destructive">{errorMessage(kase.error)}</p>
  if (!kase.data) return <Skeleton className="h-40 w-full" />
  return sha256 ? (
    <FileImport
      key={sha256}
      kase={kase.data}
      sha256={sha256}
      onBack={() => onPick(undefined)}
    />
  ) : (
    <StartPage kase={kase.data} onPick={onPick} />
  )
}

function FileImport({
  kase,
  sha256,
  onBack,
}: {
  kase: CaseOut
  sha256: string
  onBack: () => void
}) {
  const file = useQuery(
    getEvidenceOptions({ path: { sha256 }, query: { case_id: kase.id } })
  )
  const [picked, setPicked] = React.useState<FileKind>()
  const kind = picked ?? (file.data && (fileKind(file.data) ?? "table"))
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-3">
        <Button variant="ghost" size="sm" onClick={onBack}>
          <ArrowLeftIcon />
          All files
        </Button>
        <h2 className="min-w-0 flex-1 basis-60 text-lg font-semibold break-all">
          {file.data?.original_name ?? shortHash(sha256)}
        </h2>
        {kind ? (
          <Segmented
            label="What the file is"
            value={kind}
            options={[
              { value: "table", label: "Spreadsheet" },
              { value: "stream", label: "Entity stream" },
            ]}
            onChange={setPicked}
          />
        ) : null}
      </div>
      {file.isError ? (
        <p role="alert" className="text-destructive">
          {errorMessage(file.error)}
        </p>
      ) : kind === "table" ? (
        <TableImport kase={kase} sha256={sha256} />
      ) : kind === "stream" ? (
        <StreamImport kase={kase} sha256={sha256} />
      ) : (
        <Skeleton className="h-72 w-full" />
      )}
    </div>
  )
}

function StartPage({
  kase,
  onPick,
}: {
  kase: CaseOut
  onPick: (sha256: string) => void
}) {
  const queryClient = useQueryClient()
  const input = React.useRef<HTMLInputElement>(null)
  const [dragging, setDragging] = React.useState(false)
  const archived = kase.status === "archived"
  const upload = useMutation({
    ...uploadEvidenceMutation(),
    onSuccess: (item) => {
      void queryClient.invalidateQueries({
        queryKey: listEvidenceInfiniteQueryKey({ path: { case_id: kase.id } }),
      })
      onPick(item.sha256)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const take = (files: FileList | null) => {
    if (files?.[0] && !archived)
      upload.mutate({ path: { case_id: kase.id }, body: { file: files[0] } })
  }
  return (
    <div className="flex flex-col gap-6">
      <div
        onDragOver={(e) => {
          e.preventDefault()
          setDragging(true)
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={(e) => {
          e.preventDefault()
          setDragging(false)
          take(e.dataTransfer.files)
        }}
        className={cn(
          "flex flex-col items-center gap-3 rounded-xl border border-dashed bg-card px-6 py-9 text-center",
          dragging && "border-ring bg-selection"
        )}
      >
        <h2 className="text-lg font-semibold">
          Turn a file into people, companies and links
        </h2>
        <p className="max-w-xl text-muted-foreground">
          A spreadsheet (CSV or Excel), or a stream of FollowTheMoney entities.
          You say what the columns mean and see what would be added first. The
          file is kept as evidence.
        </p>
        <input
          ref={input}
          type="file"
          hidden
          accept={ACCEPT}
          aria-label="Upload a file to import"
          onChange={(e) => {
            take(e.target.files)
            e.target.value = ""
          }}
        />
        <Button
          disabled={archived || upload.isPending}
          onClick={() => input.current?.click()}
        >
          {upload.isPending ? <Spinner /> : <UploadIcon />}
          Upload a file
        </Button>
        {archived ? (
          <p className="text-sm text-muted-foreground">
            This case is archived, so nothing can be added to it.
          </p>
        ) : null}
      </div>
      <Files kase={kase} onPick={onPick} />
      <Imports kase={kase} />
    </div>
  )
}

/** Files of the case that can be imported. */
function Files({
  kase,
  onPick,
}: {
  kase: CaseOut
  onPick: (sha256: string) => void
}) {
  const evidence = useInfiniteQuery(evidenceInfiniteOptions(kase.id))
  const items = (evidence.data?.pages.flatMap((p) => p.items) ?? []).filter(
    (item) => fileKind(item)
  )
  if (evidence.isError)
    return <p className="text-destructive">{errorMessage(evidence.error)}</p>
  if (!items.length && !evidence.hasNextPage) return null
  return (
    <section aria-labelledby="import-files" className="flex flex-col gap-2">
      <h2 id="import-files" className="text-lg font-semibold">
        Files in this case
      </h2>
      <ul className="rounded-xl border bg-card">
        {items.map((item) => (
          <li
            key={item.sha256}
            className="flex flex-wrap items-center gap-3 border-b px-5 py-3 last:border-b-0"
          >
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="font-semibold break-all">
                {item.original_name ?? shortHash(item.sha256)}
              </span>
              <span className="text-sm text-muted-foreground">
                {fileKind(item) === "table" ? "Spreadsheet" : "Entity stream"},{" "}
                {formatBytes(item.size)}, <Time value={item.captured_at} />
              </span>
            </span>
            <Button
              variant="outline"
              size="sm"
              aria-label={`Import ${item.original_name ?? shortHash(item.sha256)}`}
              onClick={() => onPick(item.sha256)}
            >
              Import
            </Button>
          </li>
        ))}
        {evidence.hasNextPage ? (
          <li className="px-5 py-3">
            <Button
              variant="outline"
              size="sm"
              disabled={evidence.isFetchingNextPage}
              onClick={() => void evidence.fetchNextPage()}
            >
              Look through more files
            </Button>
          </li>
        ) : null}
      </ul>
    </section>
  )
}

/** What was imported into the case, each with its undo. */
function Imports({ kase }: { kase: CaseOut }) {
  const imports = useQuery(listImportsOptions({ path: { case_id: kase.id } }))
  if (imports.isError)
    return <p className="text-destructive">{errorMessage(imports.error)}</p>
  if (!imports.data?.items.length) return null
  return (
    <section aria-labelledby="imports" className="flex flex-col gap-2">
      <h2 id="imports" className="text-lg font-semibold">
        Imported so far
      </h2>
      <ul className="rounded-xl border bg-card">
        {imports.data.items.map((done) => (
          <li
            key={done.id}
            className="flex flex-wrap items-center gap-3 border-b px-5 py-3 last:border-b-0"
          >
            <span className="flex min-w-0 flex-1 flex-col">
              <span
                className={cn(
                  "font-semibold break-all",
                  done.undone_at && "font-normal text-muted-foreground"
                )}
              >
                {done.file_name ?? shortHash(done.evidence_sha256)}
              </span>
              <span className="text-sm text-muted-foreground">
                <Time value={done.created_at} />
                {done.source ? `, from ${done.source}` : ""}.{" "}
                {done.undone
                  ? `Undone: ${undidWhat(done.undone)}`
                  : didWhat(done)}
                .
              </span>
            </span>
            {done.undone_at || kase.status === "archived" ? null : (
              <UndoButton done={done} />
            )}
          </li>
        ))}
      </ul>
    </section>
  )
}
