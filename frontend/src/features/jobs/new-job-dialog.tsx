import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"

import { ApiError, errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listAdaptersOptions,
  listJobsQueryKey,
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
import { Field, FieldLabel } from "@/components/ui/field"
import { SchemaForm, defaultsOf, type FormValues } from "./schema-form"

// CORE-003: start a job with one adapter. Recipes (several adapters, operator steps) arrive with M1.
export function NewJobDialog({
  caseId,
  adapter = "",
  open,
  onOpenChange,
}: {
  caseId: string
  /** The tool picked when the dialog first shows; the first enabled one otherwise. */
  adapter?: string
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const adapters = useQuery({ ...listAdaptersOptions(), enabled: open })
  const enabled = (adapters.data ?? []).filter((a) => a.enabled)
  const [name, setName] = React.useState<string>(adapter)
  // Form values per adapter, starting from each adapter's schema defaults.
  const [edited, setEdited] = React.useState<Record<string, FormValues>>({})
  const selected = enabled.find((a) => a.name === name) ?? enabled[0]
  const values: FormValues = selected
    ? (edited[selected.name] ?? defaultsOf(selected.input_schema))
    : {}
  const setValues = (next: FormValues) => {
    if (selected) setEdited((all) => ({ ...all, [selected.name]: next }))
  }

  const create = useMutation({
    ...createJobMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      onOpenChange(false)
      void navigate({ to: "/cases/$caseId/jobs", params: { caseId } })
    },
  })
  const fieldErrors =
    create.error instanceof ApiError ? create.error.fieldErrors() : {}

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <form
          className="flex flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            if (selected)
              create.mutate({
                path: { case_id: caseId },
                body: { adapters: [selected.name], input: values },
              })
          }}
        >
          <DialogHeader>
            <DialogTitle>New job</DialogTitle>
            <DialogDescription>
              Runs in the background. Progress shows on the Jobs tab as it
              happens.
            </DialogDescription>
          </DialogHeader>
          {adapters.isPending ? (
            <p className="text-muted-foreground">Loading tools…</p>
          ) : enabled.length === 0 ? (
            <p className="text-muted-foreground">
              No tools are turned on. Turn one on under Adapter health.
            </p>
          ) : (
            <>
              <Field>
                <FieldLabel htmlFor="job-adapter">Tool</FieldLabel>
                <select
                  id="job-adapter"
                  value={selected?.name}
                  onChange={(e) => setName(e.target.value)}
                  className="h-9 rounded-md border border-input bg-transparent px-2.5 text-base"
                >
                  {enabled.map((a) => (
                    <option key={a.name} value={a.name}>
                      {a.title}
                    </option>
                  ))}
                </select>
              </Field>
              {selected ? (
                <SchemaForm
                  key={selected.name}
                  schema={selected.input_schema}
                  values={values}
                  errors={fieldErrors}
                  onChange={setValues}
                />
              ) : null}
            </>
          )}
          {create.isError && !Object.keys(fieldErrors).length ? (
            <p className="text-base text-destructive">
              {errorMessage(create.error)}
            </p>
          ) : null}
          <DialogFooter>
            <Button type="submit" disabled={!selected || create.isPending}>
              Start job
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
