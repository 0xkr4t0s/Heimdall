import * as React from "react"
import {
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { CopyIcon, TableIcon, UploadIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { evidenceInfiniteOptions } from "@/api/infinite"
import {
  deleteEvidenceMutation,
  listEvidenceInfiniteQueryKey,
  listNearDuplicatesOptions,
  listNearDuplicatesQueryKey,
  uploadEvidenceMutation,
  verifyEvidenceMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut, NearDuplicatesOut } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Time } from "@/components/time"
import { Badge } from "@/components/ui/badge"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import {
  canGeolocate,
  GeolocateButton,
} from "@/features/geolocate/geolocate-button"
import { AddToDossier } from "@/features/dossier/add-to-dossier"
import { fileKind } from "@/features/import/model"
import { ExtractButton, hasText } from "@/features/proposals/extract-button"
import { ReverseSearchButton } from "@/features/search/reverse-search-button"
import { formatBytes, shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"

// EVD-001/002/005/007: every item shows where it came from, and its SHA-256 is one click away.
export function EvidencePage({
  caseId,
  initialSha,
}: {
  caseId: string
  initialSha?: string
}) {
  const queryClient = useQueryClient()
  const sourceTitle = useSourceTitle()
  const fileInput = React.useRef<HTMLInputElement>(null)
  // Until the operator picks an item, the one asked for by link (?sha=), if any.
  const [picked, setPicked] = React.useState<string | null>()
  const selected = picked === undefined ? (initialSha ?? null) : picked
  const [dragging, setDragging] = React.useState(false)
  const evidence = useInfiniteQuery(evidenceInfiniteOptions(caseId))
  const items = evidence.data?.pages.flatMap((p) => p.items) ?? []
  const current = items.find((i) => i.sha256 === selected) ?? items[0]
  // An item asked for by link may sit on a later page: load pages until it shows.
  const missing = selected !== null && !items.some((i) => i.sha256 === selected)
  const { hasNextPage, isFetchingNextPage, fetchNextPage } = evidence
  React.useEffect(() => {
    if (missing && hasNextPage && !isFetchingNextPage) void fetchNextPage()
  }, [missing, hasNextPage, isFetchingNextPage, fetchNextPage])
  // MV-014: images here that look like other evidence, in this case or any other.
  const nearDuplicates = useQuery(
    listNearDuplicatesOptions({ path: { case_id: caseId } })
  )
  const lookalikes = new Map(
    (nearDuplicates.data ?? []).map((g) => [g.sha256, g])
  )
  const refresh = () =>
    Promise.all([
      queryClient.invalidateQueries({
        queryKey: listEvidenceInfiniteQueryKey({ path: { case_id: caseId } }),
      }),
      queryClient.invalidateQueries({
        queryKey: listNearDuplicatesQueryKey({ path: { case_id: caseId } }),
      }),
    ])

  const upload = useMutation({
    ...uploadEvidenceMutation(),
    onSuccess: (item) => {
      toast.success(`Saved ${item.original_name ?? "file"}`, {
        description: `SHA-256 ${shortHash(item.sha256)}`,
      })
      setPicked(item.sha256)
      void refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const uploadFiles = (files: FileList | null) => {
    for (const file of Array.from(files ?? []))
      upload.mutate({ path: { case_id: caseId }, body: { file } })
  }

  const dropZone = {
    onDragOver: (e: React.DragEvent) => {
      e.preventDefault()
      setDragging(true)
    },
    onDragLeave: () => setDragging(false),
    onDrop: (e: React.DragEvent) => {
      e.preventDefault()
      setDragging(false)
      uploadFiles(e.dataTransfer.files)
    },
  }

  return (
    <div
      {...dropZone}
      className={cn(
        "flex flex-col gap-4 rounded-xl",
        dragging && "outline-2 outline-ring outline-dashed"
      )}
    >
      <div className="flex flex-wrap items-center gap-3">
        <p className="text-muted-foreground">
          Files are hashed when they are saved and never changed. Drop files
          here to upload.
        </p>
        <div className="flex-1" />
        <input
          ref={fileInput}
          type="file"
          multiple
          hidden
          aria-label="Upload files"
          onChange={(e) => {
            uploadFiles(e.target.files)
            e.target.value = ""
          }}
        />
        <Link
          to="/cases/$caseId/evidence/import"
          params={{ caseId }}
          className={buttonVariants({ variant: "outline" })}
        >
          <TableIcon />
          Import data
        </Link>
        <Button
          onClick={() => fileInput.current?.click()}
          disabled={upload.isPending}
        >
          {upload.isPending ? <Spinner /> : <UploadIcon />}
          Upload
        </Button>
      </div>
      {evidence.isPending ? (
        <Skeleton className="h-40 w-full" />
      ) : evidence.isError ? (
        <p className="text-destructive">{errorMessage(evidence.error)}</p>
      ) : items.length === 0 ? (
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyTitle>No evidence yet</EmptyTitle>
            <EmptyDescription>
              Upload a file or capture a page. Every item is hashed when it is
              saved.
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button onClick={() => fileInput.current?.click()}>
              Upload a file
            </Button>
          </EmptyContent>
        </Empty>
      ) : (
        <div className="flex flex-wrap items-start gap-5">
          <div className="min-w-0 flex-[2_1_600px] overflow-x-auto rounded-xl border bg-card">
            <table className="w-full min-w-[640px] text-left">
              <thead className="border-b text-sm text-muted-foreground">
                <tr>
                  <th className="px-5 py-3 font-normal">Item</th>
                  <th className="px-3 py-3 font-normal">Captured</th>
                  <th className="px-3 py-3 font-normal">Captured by</th>
                  <th className="px-3 py-3 font-normal">SHA-256</th>
                </tr>
              </thead>
              <tbody>
                {items.map((item) => {
                  const on = item.sha256 === current?.sha256
                  return (
                    <tr
                      key={item.sha256}
                      aria-selected={on}
                      className={cn(
                        "border-b last:border-b-0",
                        on &&
                          "bg-selection shadow-[inset_3px_0_0_var(--primary)]"
                      )}
                    >
                      <td className="px-5 py-3">
                        <button
                          type="button"
                          onClick={() => setPicked(item.sha256)}
                          className="flex flex-col text-left"
                        >
                          <span className="font-semibold">
                            {item.original_name ?? shortHash(item.sha256)}
                          </span>
                          <span className="text-sm text-muted-foreground">
                            {item.mime}, {formatBytes(item.size)}
                          </span>
                          {lookalikes.has(item.sha256) ? (
                            <Badge variant="secondary" className="mt-1">
                              <CopyIcon />
                              Near-duplicate
                            </Badge>
                          ) : null}
                        </button>
                      </td>
                      <td className="px-3 py-3 text-text-secondary">
                        <Time value={item.captured_at} />
                      </td>
                      <td className="px-3 py-3 text-text-secondary">
                        {item.adapter
                          ? sourceTitle(item.adapter)
                          : item.origin === "upload"
                            ? "You"
                            : item.origin}
                      </td>
                      <td className="px-3 py-3 font-mono text-xs text-text-secondary">
                        {shortHash(item.sha256)}
                      </td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
            {evidence.hasNextPage ? (
              <div className="border-t p-3">
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => void evidence.fetchNextPage()}
                >
                  Show more
                </Button>
              </div>
            ) : null}
          </div>
          {current ? (
            <EvidenceDetail
              key={current.sha256}
              item={current}
              lookalikes={lookalikes.get(current.sha256)}
              onDeleted={() => setPicked(null)}
              refresh={refresh}
            />
          ) : null}
        </div>
      )}
    </div>
  )
}

function EvidenceDetail({
  item,
  lookalikes,
  onDeleted,
  refresh,
}: {
  item: EvidenceOut
  lookalikes: NearDuplicatesOut | undefined
  onDeleted: () => void
  refresh: () => Promise<unknown>
}) {
  const sourceTitle = useSourceTitle()
  const [confirm, setConfirm] = React.useState(false)
  const verify = useMutation({
    ...verifyEvidenceMutation(),
    onSuccess: (r) =>
      r.ok
        ? toast.success("Hash matches the stored file")
        : toast.error(r.detail ?? "Hash check failed"),
    onError: (e) => toast.error(errorMessage(e)),
  })
  const remove = useMutation({
    ...deleteEvidenceMutation(),
    onSuccess: () => {
      setConfirm(false)
      toast.success("Evidence deleted. Its hash stays on record.")
      onDeleted()
      void refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const contentUrl = `/api/evidence/${item.sha256}/content?case_id=${encodeURIComponent(item.case_id)}`
  const isImage = item.mime.startsWith("image/")

  return (
    <aside
      aria-label="Selected evidence"
      className="flex min-w-0 flex-[1_1_340px] flex-col gap-3.5 rounded-xl border bg-card px-6 py-5"
    >
      <h2 className="text-lg font-semibold break-all">
        {item.original_name ?? shortHash(item.sha256)}
      </h2>
      {isImage ? (
        <img
          src={contentUrl}
          alt=""
          className="max-h-56 w-full rounded-lg bg-media object-contain"
        />
      ) : null}
      <dl className="grid grid-cols-[104px_1fr] gap-x-3 gap-y-2.5 text-sm">
        <dt className="text-muted-foreground">SHA-256</dt>
        <dd className="font-mono text-xs leading-relaxed break-all">
          {item.sha256}
        </dd>
        <dt className="text-muted-foreground">Size and type</dt>
        <dd>
          {formatBytes(item.size)}, {item.mime}
        </dd>
        <dt className="text-muted-foreground">Captured</dt>
        <dd>
          <Time value={item.captured_at} />
        </dd>
        <dt className="text-muted-foreground">Origin</dt>
        <dd>{item.origin}</dd>
        {item.source_url ? (
          <>
            <dt className="text-muted-foreground">Source</dt>
            <dd className="break-all">{item.source_url}</dd>
          </>
        ) : null}
        {item.adapter ? (
          <>
            <dt className="text-muted-foreground">Captured by</dt>
            <dd>
              {sourceTitle(item.adapter)}{" "}
              <span className="font-mono text-xs">{item.adapter_version}</span>
            </dd>
          </>
        ) : null}
        {item.derived_from_sha256 ? (
          <>
            <dt className="text-muted-foreground">Derived from</dt>
            <dd className="font-mono text-xs">
              {shortHash(item.derived_from_sha256)}
            </dd>
          </>
        ) : null}
      </dl>
      {lookalikes ? (
        <NearDuplicateList group={lookalikes} caseId={item.case_id} />
      ) : null}
      <div className="flex flex-wrap gap-2">
        <ReverseSearchButton item={item} />
        {canGeolocate(item.mime) ? (
          <GeolocateButton caseId={item.case_id} sha256={item.sha256} />
        ) : null}
        {fileKind(item) ? (
          <Link
            to="/cases/$caseId/evidence/import"
            params={{ caseId: item.case_id }}
            search={{ sha: item.sha256 }}
            className={buttonVariants({ variant: "outline", size: "sm" })}
          >
            <TableIcon />
            Import into the graph
          </Link>
        ) : null}
        {hasText(item.mime) ? (
          <ExtractButton caseId={item.case_id} evidenceSha256={item.sha256} />
        ) : null}
        {/* A report isn't evidence for one. */}
        {item.adapter === "case_export" ? null : (
          <AddToDossier
            caseId={item.case_id}
            block={{ kind: "evidence", sha256: item.sha256 }}
          />
        )}
        <Button
          variant="outline"
          size="sm"
          render={
            <a href={contentUrl} download={item.original_name ?? item.sha256} />
          }
        >
          Download
        </Button>
        <Button
          variant="outline"
          size="sm"
          disabled={verify.isPending}
          onClick={() => verify.mutate({ path: { sha256: item.sha256 } })}
        >
          Check hash now
        </Button>
      </div>
      <div className="flex flex-col gap-2 border-t pt-3.5">
        <Button
          variant="destructive"
          size="sm"
          className="self-start"
          onClick={() => setConfirm(true)}
        >
          Delete file
        </Button>
        <span className="text-sm text-muted-foreground">
          Deleting removes the file but keeps a record with its hash. It is
          logged in the audit log.
        </span>
      </div>
      <ConfirmDialog
        open={confirm}
        onOpenChange={setConfirm}
        title="Delete this file?"
        description="The file is removed unless another case uses it. Its hash, metadata and your reason stay on record."
        confirmLabel="Delete file"
        reasonLabel="Reason"
        pending={remove.isPending}
        onConfirm={(reason) =>
          remove.mutate({
            path: { sha256: item.sha256 },
            query: { case_id: item.case_id, reason },
          })
        }
      />
    </aside>
  )
}

function NearDuplicateList({
  group,
  caseId,
}: {
  group: NearDuplicatesOut
  caseId: string
}) {
  const more = group.total - group.matches.length
  return (
    <section
      aria-label="Near-duplicates"
      className="flex flex-col gap-2 border-t pt-3.5"
    >
      <h3 className="text-sm font-semibold">
        Looks like {group.total} other {group.total === 1 ? "item" : "items"}
      </h3>
      <ul className="flex flex-col gap-1.5 text-sm">
        {group.matches.map((m) => (
          <li
            key={`${m.case_id}/${m.sha256}`}
            className="flex flex-wrap items-baseline gap-x-2"
          >
            <span className="font-medium break-all">
              {m.original_name ?? shortHash(m.sha256)}
            </span>
            <span className="text-muted-foreground">
              {m.case_id === caseId ? (
                "this case"
              ) : (
                <Link
                  to="/cases/$caseId/evidence"
                  params={{ caseId: m.case_id }}
                  className="underline-offset-4 hover:underline"
                >
                  {m.case_title}
                </Link>
              )}
              ,{" "}
              {m.sha256 === group.sha256
                ? "same file"
                : `distance ${m.distance}`}
            </span>
          </li>
        ))}
      </ul>
      {more > 0 ? (
        <span className="text-sm text-muted-foreground">and {more} more</span>
      ) : null}
    </section>
  )
}
