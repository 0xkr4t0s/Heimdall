import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { FolderPlusIcon, MoreHorizontalIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  deleteCaseMutation,
  listCasesOptions,
  listCasesQueryKey,
  updateCaseMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { PageHeader } from "@/components/page-header"
import { Segmented } from "@/components/segmented"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { NewCaseDialog } from "./new-case-dialog"
import { RenameCaseDialog } from "./rename-case-dialog"

type Filter = "open" | "archived"

// CORE-001.
export function CaseListPage() {
  const [filter, setFilter] = React.useState<Filter>("open")
  const [search, setSearch] = React.useState("")
  const [creating, setCreating] = React.useState(false)
  const all = useQuery(listCasesOptions())
  const cases = (all.data?.items ?? []).filter((c) => c.status === filter)
  const needle = search.trim().toLowerCase()
  const shown = needle
    ? cases.filter((c) =>
        [c.title, c.description, ...c.tags].some((t) =>
          t.toLowerCase().includes(needle)
        )
      )
    : cases
  const count = (status: Filter) =>
    all.data?.items.filter((c) => c.status === status).length

  return (
    <>
      <PageHeader
        title="Cases"
        actions={<Button onClick={() => setCreating(true)}>New case</Button>}
      />
      <NewCaseDialog open={creating} onOpenChange={setCreating} />
      <div className="flex w-full max-w-[1360px] flex-col gap-4 px-6 py-7 md:px-10">
        <div className="flex flex-wrap items-center gap-3">
          <Segmented
            label="Case status"
            value={filter}
            onChange={setFilter}
            options={[
              { value: "open", label: "Open", count: count("open") },
              {
                value: "archived",
                label: "Archived",
                count: count("archived"),
              },
            ]}
          />
          <Input
            aria-label="Search cases"
            placeholder="Search titles, briefs and tags"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            className="h-9 max-w-[280px]"
          />
        </div>
        {all.isPending ? (
          <Skeleton className="h-40 w-full" />
        ) : all.isError ? (
          <p className="text-destructive">{errorMessage(all.error)}</p>
        ) : shown.length === 0 ? (
          <Empty className="border bg-card">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <FolderPlusIcon />
              </EmptyMedia>
              <EmptyTitle>
                {needle
                  ? "No cases match"
                  : filter === "open"
                    ? "No open cases"
                    : "No archived cases"}
              </EmptyTitle>
              <EmptyDescription>
                {filter === "open" && !needle
                  ? "A case holds the evidence, entities, jobs and notes for one investigation. Create one to start."
                  : "Try another search or filter."}
              </EmptyDescription>
            </EmptyHeader>
            {filter === "open" && !needle ? (
              <EmptyContent>
                <Button onClick={() => setCreating(true)}>New case</Button>
              </EmptyContent>
            ) : null}
          </Empty>
        ) : (
          <div className="overflow-x-auto rounded-xl border bg-card">
            <table className="w-full min-w-[760px] text-left">
              <thead className="border-b text-[13px] text-muted-foreground">
                <tr>
                  <th className="px-5 py-3 font-normal">Case</th>
                  <th className="px-3 py-3 font-normal">Tags</th>
                  <th className="px-3 py-3 font-normal">Updated</th>
                  <th className="w-12 px-3 py-3">
                    <span className="sr-only">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {shown.map((c) => (
                  <CaseRow key={c.id} item={c} />
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </>
  )
}

function CaseRow({ item }: { item: CaseOut }) {
  const queryClient = useQueryClient()
  const [confirmDelete, setConfirmDelete] = React.useState(false)
  const [renaming, setRenaming] = React.useState(false)
  const refresh = () =>
    queryClient.invalidateQueries({ queryKey: listCasesQueryKey() })
  const update = useMutation({
    ...updateCaseMutation(),
    onSuccess: (c) => {
      void refresh()
      toast.success(c.status === "archived" ? "Case archived" : "Case reopened")
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const remove = useMutation({
    ...deleteCaseMutation(),
    onSuccess: () => {
      setConfirmDelete(false)
      void refresh()
      toast.success("Case deleted")
    },
    onError: (e) => {
      setConfirmDelete(false)
      toast.error(errorMessage(e))
    },
  })
  const archived = item.status === "archived"

  return (
    <tr className="border-b last:border-b-0">
      <td className="px-5 py-4">
        <Link
          to="/cases/$caseId"
          params={{ caseId: item.id }}
          className="text-[15px] font-semibold text-foreground hover:underline"
        >
          {item.title}
        </Link>
        {item.description ? (
          <p className="line-clamp-1 text-[13px] text-muted-foreground">
            {item.description}
          </p>
        ) : null}
      </td>
      <td className="px-3 py-4">
        <div className="flex flex-wrap gap-1.5">
          {item.tags.map((tag) => (
            <span
              key={tag}
              className="rounded-md bg-secondary px-2 py-0.5 text-[12.5px] text-text-secondary"
            >
              {tag}
            </span>
          ))}
        </div>
      </td>
      <td className="px-3 py-4 text-text-secondary">
        <Time value={item.updated_at} />
      </td>
      <td className="px-3 py-4">
        <DropdownMenu>
          <DropdownMenuTrigger
            render={
              <Button
                variant="ghost"
                size="icon"
                aria-label={`Actions for ${item.title}`}
              />
            }
          >
            <MoreHorizontalIcon />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuItem onClick={() => setRenaming(true)}>
              Rename
            </DropdownMenuItem>
            <DropdownMenuItem
              onClick={() =>
                update.mutate({
                  path: { case_id: item.id },
                  body: { status: archived ? "open" : "archived" },
                })
              }
            >
              {archived ? "Reopen" : "Archive"}
            </DropdownMenuItem>
            <DropdownMenuItem
              variant="destructive"
              onClick={() => setConfirmDelete(true)}
            >
              Delete
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
        <RenameCaseDialog
          item={item}
          open={renaming}
          onOpenChange={setRenaming}
        />
        <ConfirmDialog
          open={confirmDelete}
          onOpenChange={setConfirmDelete}
          title={`Delete "${item.title}"?`}
          description="Only cases with no jobs or evidence can be deleted. Archive a case to keep its record."
          confirmLabel="Delete case"
          pending={remove.isPending}
          onConfirm={() => remove.mutate({ path: { case_id: item.id } })}
        />
      </td>
    </tr>
  )
}
