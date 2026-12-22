import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { PlusIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import {
  createDossierMutation,
  getCaseOptions,
  listDossiersOptions,
  listDossiersQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"

export function DossiersPage({ caseId }: { caseId: string }) {
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const dossiers = useQuery(listDossiersOptions({ path: { case_id: caseId } }))
  const [open, setOpen] = React.useState(false)
  const archived = kase.data?.status === "archived"

  if (dossiers.isPending) return <Skeleton className="h-64 w-full" />
  if (dossiers.isError)
    return <p className="text-destructive">{errorMessage(dossiers.error)}</p>
  const make = (
    <Button disabled={!kase.data || archived} onClick={() => setOpen(true)}>
      <PlusIcon />
      New dossier
    </Button>
  )
  return (
    <div className="flex max-w-[960px] flex-col gap-5">
      {dossiers.data.length === 0 ? (
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyTitle>No dossiers yet</EmptyTitle>
            <EmptyDescription>
              Write up the case, with tables, maps, evidence and connections in
              between that stay up to date until you export it.
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{make}</EmptyContent>
        </Empty>
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-3">
            <p className="max-w-2xl flex-1 basis-80 text-muted-foreground">
              Your own words with live pieces of the case in between. An export
              keeps them as they are at that moment.
            </p>
            {make}
          </div>
          <ul
            aria-label="Dossiers"
            className="divide-y rounded-xl border bg-card"
          >
            {dossiers.data.map((d) => (
              <li
                key={d.id}
                className="flex flex-wrap items-baseline gap-x-4 gap-y-1 px-5 py-3"
              >
                <Link
                  to="/cases/$caseId/dossiers/$dossierId"
                  params={{ caseId, dossierId: d.id }}
                  className="min-w-0 flex-1 basis-60 font-semibold break-words hover:underline"
                >
                  <bdi>{d.title}</bdi>
                </Link>
                <span className="text-sm text-muted-foreground">
                  {d.blocks === 1 ? "1 block" : `${d.blocks} blocks`}
                </span>
                <span className="text-sm text-muted-foreground">
                  changed <Time value={d.updated_at} />
                </span>
                <span className="text-sm text-muted-foreground">
                  {d.exported_at ? (
                    <>
                      exported <Time value={d.exported_at} />
                    </>
                  ) : (
                    "never exported"
                  )}
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
      <NewDialog caseId={caseId} open={open} onOpenChange={setOpen} />
    </div>
  )
}

function NewDialog({
  caseId,
  open,
  onOpenChange,
}: {
  caseId: string
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const id = React.useId()
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const [title, setTitle] = React.useState("")
  const create = useMutation({
    ...createDossierMutation(),
    onSuccess: (made) => {
      void queryClient.invalidateQueries({
        queryKey: listDossiersQueryKey({ path: { case_id: caseId } }),
      })
      void navigate({
        to: "/cases/$caseId/dossiers/$dossierId",
        params: { caseId, dossierId: made.id },
      })
    },
  })
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        create.reset()
        onOpenChange(next)
      }}
    >
      <DialogContent className="sm:max-w-md">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault()
            if (title.trim())
              create.mutate({
                path: { case_id: caseId },
                body: { title: title.trim() },
              })
          }}
        >
          <DialogHeader>
            <DialogTitle>New dossier</DialogTitle>
            <DialogDescription>
              The title is also the report's when you export it.
            </DialogDescription>
          </DialogHeader>
          <Field>
            <FieldLabel htmlFor={id}>Title</FieldLabel>
            <Input
              id={id}
              dir="auto"
              maxLength={300}
              value={title}
              onChange={(e) => setTitle(e.target.value)}
            />
          </Field>
          {create.isError ? (
            <p className="text-destructive">{errorMessage(create.error)}</p>
          ) : null}
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => onOpenChange(false)}
            >
              Cancel
            </Button>
            <Button type="submit" disabled={!title.trim() || create.isPending}>
              Create
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
