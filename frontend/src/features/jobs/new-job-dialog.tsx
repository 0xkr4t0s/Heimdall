import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"

import { ApiError, errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listAdaptersOptions,
  listJobsQueryKey,
  listRecipesOptions,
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
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field"
import { useStartRecipe } from "@/features/recipes/use-start-recipe"
import { SchemaForm, defaultsOf, type FormValues } from "./schema-form"

/** A recipe's value in the select, apart from every adapter's name. */
const RECIPE = "recipe:"

// CORE-003: start a job with one adapter; CORE-013: or a recipe, a chain of them.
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
  const recipes = useQuery({ ...listRecipesOptions(), enabled: open })
  const chains = (recipes.data ?? []).filter((r) => r.enabled)
  const recipe = chains.find((r) => RECIPE + r.name === name)
  const selected = recipe ?? enabled.find((a) => a.name === name) ?? enabled[0]
  // A recipe and an adapter can share a name.
  const key = recipe ? RECIPE + recipe.name : selected?.name
  const values: FormValues =
    selected && key ? (edited[key] ?? defaultsOf(selected.input_schema)) : {}
  const setValues = (next: FormValues) => {
    if (key) setEdited((all) => ({ ...all, [key]: next }))
  }

  const create = useMutation({
    ...createJobMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      started()
    },
  })
  const start = useStartRecipe()
  const started = () => {
    onOpenChange(false)
    void navigate({ to: "/cases/$caseId/jobs", params: { caseId } })
  }
  const error = recipe ? start.error : create.error
  const fieldErrors = error instanceof ApiError ? error.fieldErrors() : {}

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-lg">
        <form
          className="flex flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            if (recipe)
              start.mutate(
                {
                  path: { case_id: caseId },
                  body: { recipe: recipe.name, input: values },
                },
                { onSuccess: started }
              )
            else if (selected)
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
                <FieldLabel htmlFor="job-adapter">Tool or recipe</FieldLabel>
                <select
                  id="job-adapter"
                  value={key}
                  onChange={(e) => setName(e.target.value)}
                  className="h-9 rounded-md border border-input bg-transparent px-2.5 text-base"
                >
                  {chains.length ? (
                    <optgroup label="Recipes">
                      {chains.map((r) => (
                        <option key={r.name} value={RECIPE + r.name}>
                          {r.title}
                        </option>
                      ))}
                    </optgroup>
                  ) : null}
                  <optgroup label="Tools">
                    {enabled.map((a) => (
                      <option key={a.name} value={a.name}>
                        {a.title}
                      </option>
                    ))}
                  </optgroup>
                </select>
                {recipe ? (
                  <FieldDescription>{recipe.summary}</FieldDescription>
                ) : null}
              </Field>
              {selected ? (
                <SchemaForm
                  key={key}
                  caseId={caseId}
                  schema={selected.input_schema}
                  values={values}
                  errors={fieldErrors}
                  onChange={setValues}
                />
              ) : null}
            </>
          )}
          {error && !Object.keys(fieldErrors).length ? (
            <p className="text-base text-destructive">{errorMessage(error)}</p>
          ) : null}
          <DialogFooter>
            <Button
              type="submit"
              disabled={!selected || create.isPending || start.isPending}
            >
              Start job
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
