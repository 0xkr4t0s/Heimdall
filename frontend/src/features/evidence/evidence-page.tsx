import * as React from "react"
import {
  keepPreviousData,
  useInfiniteQuery,
  useMutation,
  useQuery,
} from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { TableIcon, UploadIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  evidenceGroupsInfiniteOptions,
  evidenceInfiniteOptions,
} from "@/api/infinite"
import {
  listNearDuplicatesOptions,
  uploadEvidenceMutation,
} from "@/api/gen/@tanstack/react-query.gen"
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
import { shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import { EvidenceDetail } from "./evidence-detail"
import { EvidenceGallery } from "./evidence-gallery"
import { EvidenceList } from "./evidence-list"
import { EvidenceItem } from "./evidence-panel"
import { EvidenceToolbar } from "./evidence-toolbar"
import { filterOf, sectionsOf, type EvidenceSearch } from "./groups"
import { useOpenEvidence } from "./open-evidence"
import { useRefreshEvidence } from "./use-refresh-evidence"

const NO_FILTER = { q: undefined, kind: undefined, origin: undefined }

// EVD-001/002/005/007, UI-010: a case's files as pictures, grouped by where they came from, or as a
// list. Every item shows where it came from, and its SHA-256 is one click away.
export function EvidencePage({
  caseId,
  search,
  onSearchChange,
}: {
  caseId: string
  search: EvidenceSearch
  /** Changes these parts of the address and leaves the rest. */
  onSearchChange: (change: Partial<EvidenceSearch>) => void
}) {
  const fileInput = React.useRef<HTMLInputElement>(null)
  const aside = React.useRef<HTMLElement>(null)
  const [dragging, setDragging] = React.useState(false)
  const list = search.view === "list"
  const filter = filterOf(search)
  const filtered = Object.keys(filter).length > 0
  // What was found before stays until the next answer is there.
  const asGroups = useInfiniteQuery({
    ...evidenceGroupsInfiniteOptions(caseId, filter),
    enabled: !list,
    placeholderData: keepPreviousData,
  })
  const asList = useInfiniteQuery({
    ...evidenceInfiniteOptions(caseId, filter),
    enabled: list,
    placeholderData: keepPreviousData,
  })
  const evidence = list ? asList : asGroups
  const sections = sectionsOf(
    asGroups.data?.pages.flatMap((p) => p.items) ?? []
  )
  const entries = sections.flatMap((s) => s.items)
  const items = list
    ? (asList.data?.pages.flatMap((p) => p.items) ?? [])
    : entries
  // Until the operator picks an item, the first one that was looked for.
  const first = list ? items[0] : entries.find((i) => i.matches)
  const selected = search.sha ?? first?.sha256
  const current = items.find((i) => i.sha256 === selected)

  // MV-014: images here that look like other evidence, in this case or any other.
  const nearDuplicates = useQuery(
    listNearDuplicatesOptions({ path: { case_id: caseId } })
  )
  const lookalikes = new Set((nearDuplicates.data ?? []).map((g) => g.sha256))
  const refresh = useRefreshEvidence(caseId)
  const openEvidence = useOpenEvidence()

  const pick = (sha: string) => {
    // On a narrow screen the details stand under everything else, out of sight. There the item opens
    // in the panel, which Back closes at the same place.
    const top = aside.current?.getBoundingClientRect().top ?? 0
    if (top > window.innerHeight) openEvidence({ caseId, sha256: sha })
    else onSearchChange({ sha })
  }

  // An upload can end after the operator went to another screen, which must not bring them back.
  const here = React.useRef(false)
  React.useEffect(() => {
    here.current = true
    return () => {
      here.current = false
    }
  }, [])
  const upload = useMutation({
    ...uploadEvidenceMutation(),
    onSuccess: (item) => {
      toast.success(`Saved ${item.original_name ?? "file"}`, {
        description: `SHA-256 ${shortHash(item.sha256)}`,
      })
      if (here.current) onSearchChange({ sha: item.sha256 })
      void refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const uploadFiles = (files: FileList | null) => {
    for (const file of Array.from(files ?? []))
      upload.mutate({ path: { case_id: caseId }, body: { file } })
  }

  // A picture of this page that is dragged comes as a file too. It is no new evidence.
  const ownDrag = React.useRef(false)
  const dropZone = {
    onDragStart: () => {
      ownDrag.current = true
    },
    onDragEnd: () => {
      ownDrag.current = false
    },
    onDragOver: (e: React.DragEvent) => {
      if (ownDrag.current) return
      e.preventDefault()
      setDragging(true)
    },
    onDragLeave: (e: React.DragEvent) => {
      // Going over a tile isn't leaving.
      if (
        e.relatedTarget instanceof Node &&
        e.currentTarget.contains(e.relatedTarget)
      )
        return
      setDragging(false)
    },
    onDrop: (e: React.DragEvent) => {
      if (ownDrag.current) return
      e.preventDefault()
      setDragging(false)
      uploadFiles(e.dataTransfer.files)
    },
  }

  return (
    <div
      {...dropZone}
      className={cn(
        "flex min-h-full flex-col gap-5 rounded-xl",
        dragging && "outline-2 outline-offset-8 outline-ring outline-dashed"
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
      <EvidenceToolbar search={search} onSearchChange={onSearchChange} />
      {evidence.isPending ? (
        <Skeleton className="h-40 w-full" />
      ) : evidence.isError && !evidence.data ? (
        <p className="text-destructive">{errorMessage(evidence.error)}</p>
      ) : items.length === 0 && !filtered && !search.sha ? (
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
        <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,1fr)_minmax(20rem,24rem)]">
          <div
            aria-busy={evidence.isPlaceholderData}
            className={cn(
              "flex min-w-0 flex-col gap-5",
              evidence.isPlaceholderData && "opacity-60"
            )}
          >
            {items.length === 0 ? (
              <Empty className="border bg-card">
                <EmptyHeader>
                  <EmptyTitle>Nothing matches</EmptyTitle>
                  <EmptyDescription>
                    No file in this case fits the search and the filters.
                  </EmptyDescription>
                </EmptyHeader>
                <EmptyContent>
                  <Button
                    variant="outline"
                    onClick={() => onSearchChange(NO_FILTER)}
                  >
                    Show everything
                  </Button>
                </EmptyContent>
              </Empty>
            ) : list ? (
              <EvidenceList
                items={items}
                selected={selected}
                lookalikes={lookalikes}
                onSelect={pick}
              />
            ) : (
              <EvidenceGallery
                sections={sections}
                selected={selected}
                lookalikes={lookalikes}
                onSelect={pick}
              />
            )}
            {evidence.hasNextPage ? (
              <Button
                variant="outline"
                size="sm"
                className="self-start"
                disabled={evidence.isFetchingNextPage}
                onClick={() => void evidence.fetchNextPage()}
              >
                Show more
              </Button>
            ) : null}
          </div>
          {selected ? (
            <aside
              ref={aside}
              key={selected}
              aria-label="Selected evidence"
              className="min-w-0 rounded-xl border bg-card px-6 py-5 lg:sticky lg:top-5 lg:max-h-[calc(100svh-2.5rem)] lg:overflow-y-auto"
            >
              {current ? (
                <EvidenceDetail
                  item={current}
                  onDeleted={() => onSearchChange({ sha: undefined })}
                />
              ) : (
                <>
                  {filtered ? (
                    <p className="mb-3.5 text-sm text-muted-foreground">
                      The search and the filters leave this file out.{" "}
                      <button
                        type="button"
                        className="text-accent-foreground hover:underline"
                        onClick={() => onSearchChange(NO_FILTER)}
                      >
                        Show everything
                      </button>
                    </p>
                  ) : null}
                  {/* An upload that isn't listed yet, or an item further down. */}
                  <EvidenceItem
                    caseId={caseId}
                    sha256={selected}
                    onDeleted={() => onSearchChange({ sha: undefined })}
                  />
                </>
              )}
            </aside>
          ) : null}
        </div>
      )}
    </div>
  )
}
