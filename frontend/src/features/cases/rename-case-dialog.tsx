import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getCaseQueryKey,
  listCasesQueryKey,
  updateCaseMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"

// CORE-001: rename a case. The audit log keeps the old title.
export function RenameCaseDialog({
  item,
  open,
  onOpenChange,
}: {
  item: CaseOut
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const queryClient = useQueryClient()
  const rename = useMutation({
    ...updateCaseMutation(),
    onSuccess: () => {
      onOpenChange(false)
      toast.success("Case renamed")
      void queryClient.invalidateQueries({ queryKey: listCasesQueryKey() })
      void queryClient.invalidateQueries({
        queryKey: getCaseQueryKey({ path: { case_id: item.id } }),
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })

  const onSubmit = (e: React.FormEvent<HTMLFormElement>) => {
    e.preventDefault()
    const title = String(new FormData(e.currentTarget).get("title")).trim()
    if (!title || title === item.title) return onOpenChange(false)
    rename.mutate({ path: { case_id: item.id }, body: { title } })
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <form onSubmit={onSubmit} className="flex flex-col gap-5">
          <DialogHeader>
            <DialogTitle>Rename case</DialogTitle>
          </DialogHeader>
          <Field>
            <FieldLabel htmlFor={`rename-${item.id}`}>Title</FieldLabel>
            <Input
              id={`rename-${item.id}`}
              name="title"
              defaultValue={item.title}
              required
              maxLength={300}
              autoFocus
            />
          </Field>
          <DialogFooter>
            <Button type="submit" disabled={rename.isPending}>
              Rename case
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
