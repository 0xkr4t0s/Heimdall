import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"

import { ApiError, errorMessage } from "@/api/errors"
import {
  createCaseMutation,
  listCasesQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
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
  Field,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Textarea } from "@/components/ui/textarea"

export function NewCaseDialog({
  open,
  onOpenChange,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const create = useMutation({
    ...createCaseMutation(),
    onSuccess: (created) => {
      void queryClient.invalidateQueries({ queryKey: listCasesQueryKey() })
      onOpenChange(false)
      void navigate({ to: "/cases/$caseId", params: { caseId: created.id } })
    },
  })
  const fieldErrors =
    create.error instanceof ApiError ? create.error.fieldErrors() : {}

  function onSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    create.mutate({
      body: {
        title: String(form.get("title") ?? ""),
        description: String(form.get("description") ?? ""),
        tags: String(form.get("tags") ?? "")
          .split(",")
          .map((t) => t.trim())
          .filter(Boolean),
      },
    })
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <form onSubmit={onSubmit} className="flex flex-col gap-5">
          <DialogHeader>
            <DialogTitle>New case</DialogTitle>
            <DialogDescription>
              A case holds the evidence, entities, jobs and notes for one
              investigation.
            </DialogDescription>
          </DialogHeader>
          <FieldGroup>
            <Field data-invalid={Boolean(fieldErrors.title)}>
              <FieldLabel htmlFor="case-title">Title</FieldLabel>
              <Input
                id="case-title"
                name="title"
                required
                maxLength={300}
                autoFocus
              />
              {fieldErrors.title ? (
                <FieldError>{fieldErrors.title}</FieldError>
              ) : null}
            </Field>
            <Field>
              <FieldLabel htmlFor="case-description">Brief</FieldLabel>
              <Textarea id="case-description" name="description" rows={3} />
              <FieldDescription>What you want to find out.</FieldDescription>
            </Field>
            <Field>
              <FieldLabel htmlFor="case-tags">Tags</FieldLabel>
              <Input id="case-tags" name="tags" placeholder="media, maritime" />
            </Field>
          </FieldGroup>
          {create.isError && !Object.keys(fieldErrors).length ? (
            <p className="text-base text-destructive">
              {errorMessage(create.error)}
            </p>
          ) : null}
          <DialogFooter>
            <Button type="submit" disabled={create.isPending}>
              Create case
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
