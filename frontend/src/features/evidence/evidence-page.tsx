import * as React from "react"
import { useInfiniteQuery, useMutation, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { CopyIcon, TableIcon, UploadIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { evidenceInfiniteOptions } from "@/api/infinite"
import {
  listNearDuplicatesOptions,
  uploadEvidenceMutation,
} from "@/api/gen/@tanstack/react-query.gen"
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
import { formatBytes, shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import { EvidenceDetail } from "./evidence-detail"
import { useRefreshEvidence } from "./use-refresh-evidence"

// EVD-001/002/005/007: every item shows where it came from, and its SHA-256 is one click away.
export function EvidencePage({
  caseId,
  initialSha,
}: {
  caseId: string
  initialSha?: string
}) {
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
  const refresh = useRefreshEvidence(caseId)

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
            <aside
              key={current.sha256}
              aria-label="Selected evidence"
              className="min-w-0 flex-[1_1_340px] rounded-xl border bg-card px-6 py-5"
            >
              <EvidenceDetail
                item={current}
                onDeleted={() => setPicked(null)}
              />
            </aside>
          ) : null}
        </div>
      )}
    </div>
  )
}
