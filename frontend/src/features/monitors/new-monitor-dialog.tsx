import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  createMonitorMutation,
  listAdaptersOptions,
  listCasesOptions,
  listMonitorKindsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AlertOut, MonitorOut } from "@/api/gen/types.gen"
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
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import {
  SchemaForm,
  defaultsOf,
  type FormValues,
} from "@/features/jobs/schema-form"
import {
  INTERVALS,
  MEDIA,
  SEVERITY,
  invalidateMonitors,
  reportsText,
  watchSchema,
} from "./model"

const SELECT =
  "h-9 rounded-md border border-input bg-transparent px-2.5 text-base"

// CORE-008: watch one tool with one input. Only the tools the server can compare are offered.
export function NewMonitorDialog({
  open,
  onOpenChange,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const queryClient = useQueryClient()
  const cases = useQuery({
    ...listCasesOptions({ query: { status: "open" } }),
    enabled: open,
  })
  const adapters = useQuery({ ...listAdaptersOptions(), enabled: open })
  const kinds = useQuery({ ...listMonitorKindsOptions(), enabled: open })
  const openCases = cases.data?.items ?? []
  const tools = (kinds.data?.items ?? []).flatMap((kind) => {
    const adapter = adapters.data?.find((a) => a.name === kind.adapter)
    return adapter?.enabled ? [{ kind, adapter }] : []
  })

  const [caseId, setCaseId] = React.useState("")
  const [name, setName] = React.useState("")
  const [tool, setTool] = React.useState("")
  const [everyS, setEveryS] = React.useState(86_400)
  const [severity, setSeverity] = React.useState<AlertOut["severity"]>("info")
  const [media, setMedia] = React.useState<MonitorOut["media"]>("keep")
  // Form values per tool, starting from each tool's schema defaults.
  const [edited, setEdited] = React.useState<Record<string, FormValues>>({})
  const inCase = openCases.find((c) => c.id === caseId) ?? openCases[0]
  const chosen = tools.find((t) => t.adapter.name === tool) ?? tools[0]
  const schema = chosen
    ? watchSchema(chosen.adapter.input_schema, chosen.kind)
    : {}
  const values: FormValues = chosen
    ? (edited[chosen.adapter.name] ?? defaultsOf(schema))
    : {}

  const create = useMutation({
    ...createMonitorMutation(),
    onSuccess: (m) => {
      invalidateMonitors(queryClient)
      toast.success(`Watching ${m.name}. The first check has started.`)
      onOpenChange(false)
      setName("")
      setEdited({})
    },
  })
  const errors =
    create.error instanceof ApiError ? create.error.fieldErrors() : {}
  const loading = cases.isPending || adapters.isPending || kinds.isPending
  const failed = cases.error ?? adapters.error ?? kinds.error
  const missing = !inCase
    ? "Create a case first: a monitor belongs to one."
    : "None of the tools that can be watched is turned on. Turn one on under Adapter health."

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-lg">
        <form
          className="flex flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            if (chosen && inCase)
              create.mutate({
                body: {
                  case_id: inCase.id,
                  name,
                  adapter: chosen.adapter.name,
                  input: values,
                  every_s: everyS,
                  severity,
                  ...(chosen.kind.media ? { media } : {}),
                },
              })
          }}
        >
          <DialogHeader>
            <DialogTitle>New monitor</DialogTitle>
            <DialogDescription>
              Runs a tool again and again, and tells you what is different.
            </DialogDescription>
          </DialogHeader>
          {failed ? (
            <p className="text-destructive">{errorMessage(failed)}</p>
          ) : loading ? (
            <p className="text-muted-foreground">Loading tools…</p>
          ) : !chosen || !inCase ? (
            <p className="text-muted-foreground">{missing}</p>
          ) : (
            <>
              <Field data-invalid={Boolean(errors.name)}>
                <FieldLabel htmlFor="monitor-name">Name</FieldLabel>
                <Input
                  id="monitor-name"
                  value={name}
                  maxLength={200}
                  required
                  onChange={(e) => setName(e.target.value)}
                />
                {errors.name ? <FieldError>{errors.name}</FieldError> : null}
              </Field>
              <Field>
                <FieldLabel htmlFor="monitor-case">Case</FieldLabel>
                <select
                  id="monitor-case"
                  value={inCase.id}
                  onChange={(e) => setCaseId(e.target.value)}
                  className={SELECT}
                >
                  {openCases.map((c) => (
                    <option key={c.id} value={c.id}>
                      {c.title}
                    </option>
                  ))}
                </select>
              </Field>
              <Field>
                <FieldLabel htmlFor="monitor-tool">Tool</FieldLabel>
                <select
                  id="monitor-tool"
                  value={chosen.adapter.name}
                  onChange={(e) => {
                    setTool(e.target.value)
                    create.reset()
                  }}
                  className={SELECT}
                >
                  {tools.map(({ adapter }) => (
                    <option key={adapter.name} value={adapter.name}>
                      {adapter.title}
                    </option>
                  ))}
                </select>
                <FieldDescription>{reportsText(chosen.kind)}</FieldDescription>
              </Field>
              <SchemaForm
                caseId={inCase.id}
                schema={schema}
                values={values}
                errors={errors}
                onChange={(next) =>
                  setEdited((all) => ({ ...all, [chosen.adapter.name]: next }))
                }
              />
              {chosen.kind.media ? (
                <Field>
                  <FieldLabel htmlFor="monitor-media">
                    New photos and videos
                  </FieldLabel>
                  <select
                    id="monitor-media"
                    value={media}
                    onChange={(e) =>
                      setMedia(e.target.value as MonitorOut["media"])
                    }
                    className={SELECT}
                  >
                    {Object.entries(MEDIA).map(([value, label]) => (
                      <option key={value} value={value}>
                        {label}
                      </option>
                    ))}
                  </select>
                  <FieldDescription>
                    Searching sends the photo, or frames of the video, to the
                    outside search engines without asking each time, one at a
                    time. A video on YouTube is saved only when it is searched.
                  </FieldDescription>
                </Field>
              ) : null}
              <div className="grid gap-4 sm:grid-cols-2">
                <Field>
                  <FieldLabel htmlFor="monitor-every">Check</FieldLabel>
                  <select
                    id="monitor-every"
                    value={everyS}
                    onChange={(e) => setEveryS(Number(e.target.value))}
                    className={SELECT}
                  >
                    {INTERVALS.map((i) => (
                      <option key={i.value} value={i.value}>
                        {i.label}
                      </option>
                    ))}
                  </select>
                </Field>
                <Field>
                  <FieldLabel htmlFor="monitor-severity">
                    Importance of its alerts
                  </FieldLabel>
                  <select
                    id="monitor-severity"
                    value={severity}
                    onChange={(e) =>
                      setSeverity(e.target.value as AlertOut["severity"])
                    }
                    className={SELECT}
                  >
                    {Object.entries(SEVERITY).map(([value, label]) => (
                      <option key={value} value={value}>
                        {label}
                      </option>
                    ))}
                  </select>
                </Field>
              </div>
            </>
          )}
          {create.isError ? (
            <p className="text-destructive">{errorMessage(create.error)}</p>
          ) : null}
          <DialogFooter>
            <Button
              type="submit"
              disabled={!chosen || !inCase || create.isPending}
            >
              Start watching
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
