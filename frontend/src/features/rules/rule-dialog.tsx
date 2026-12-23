import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  createRuleMutation,
  listAlertsOptions,
  listMonitorKindsOptions,
  listMonitorsOptions,
  listRecipesOptions,
  listRuleKindsOptions,
  updateRuleMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  AlertOut,
  MonitorKind,
  MonitorOut,
  RecipeOut,
  RuleKindsOut,
  RuleOut,
} from "@/api/gen/types.gen"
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
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { dollars, parseCount, parseDollars } from "@/features/geolocate/agent"
import {
  SchemaForm,
  defaultsOf,
  type FormValues,
} from "@/features/jobs/schema-form"
import { changesOf } from "@/features/monitors/model"
import {
  AGENT_LIMITS,
  DEFAULT_LIMITS,
  PHOTO,
  SUBJECT,
  actionTitle,
  changeTaken,
  changeText,
  changesOffered,
  invalidateRules,
  readSource,
  sourceText,
  sourcesFor,
  sourcesOfField,
  textFields,
  usualRecipe,
  usualTake,
  withoutFields,
  type ChangeKind,
} from "./model"

const SELECT =
  "h-9 rounded-md border border-input bg-transparent px-2.5 text-base"
/** A field that is the same every time, among the sources in its select. */
const FIXED = "fixed"
/** `new_video` sends frames out, so a rule names where to (ADR-0058). */
const ENGINES = "engines"
/** The geolocation agent, among the recipes in the select. */
const AGENT = "agent:geolocate"

/** A new rule on a monitor (null: one that is gone, so any of the case), or one to change. */
export type RuleTarget =
  | { caseId: string; monitorId: string | null; alert?: AlertOut }
  | { rule: RuleOut }

// CORE-016: when a monitor finds something, start a recipe with values from the alert, or the
// geolocation agent on a photo of it, within limits.
export function RuleDialog({
  target,
  onClose,
}: {
  target: RuleTarget
  onClose: () => void
}) {
  const rule = "rule" in target ? target.rule : undefined
  const monitorId = "rule" in target ? target.rule.monitor_id : target.monitorId
  const alert = "rule" in target ? undefined : target.alert
  const monitors = useQuery(listMonitorsOptions())
  const kinds = useQuery(listMonitorKindsOptions())
  const ruleKinds = useQuery(listRuleKindsOptions())
  const recipes = useQuery(listRecipesOptions())
  // Its last alerts, to show what the rule would have taken.
  const recent = useQuery({
    ...listAlertsOptions({ query: { monitor_id: monitorId, limit: 20 } }),
    enabled: !alert && monitorId !== null,
  })
  const failed =
    monitors.error ?? kinds.error ?? ruleKinds.error ?? recipes.error
  const ready =
    monitors.data &&
    kinds.data &&
    ruleKinds.data &&
    recipes.data &&
    (recent.isFetched || !recent.isEnabled)

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{rule ? "Change the rule" : "New rule"}</DialogTitle>
          <DialogDescription>
            Starts work for you when an alert comes in, once per alert. What it
            starts never sets off another rule.
          </DialogDescription>
        </DialogHeader>
        {failed ? (
          <p className="text-destructive">{errorMessage(failed)}</p>
        ) : !ready ? (
          <p className="text-muted-foreground">Loading…</p>
        ) : (
          <RuleForm
            target={target}
            monitor={monitors.data.items.find((m) => m.id === monitorId)}
            kinds={kinds.data.items}
            ruleKinds={ruleKinds.data}
            recipes={recipes.data}
            example={
              alert ??
              recent.data?.items.find(
                (a) => a.kind === "changes" && !a.rule_start_id
              )
            }
            onClose={onClose}
          />
        )}
      </DialogContent>
    </Dialog>
  )
}

/** What was chosen for one recipe. */
type Chosen = { take: Record<string, string>; input: FormValues }

function RuleForm({
  target,
  monitor,
  kinds,
  ruleKinds,
  recipes,
  example,
  onClose,
}: {
  target: RuleTarget
  /** The monitor it was made from, or listens to. */
  monitor: MonitorOut | undefined
  kinds: MonitorKind[]
  ruleKinds: RuleKindsOut
  recipes: RecipeOut[]
  example: AlertOut | undefined
  onClose: () => void
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const rule = "rule" in target ? target.rule : undefined

  const [any, setAny] = React.useState(!monitor)
  const listens = any ? undefined : monitor
  const kind = kinds.find((k) => k.adapter === listens?.adapter)
  const [name, setName] = React.useState<string | null>(rule?.name ?? null)
  const [picked, setPicked] = React.useState<ChangeKind[] | null>(
    rule?.changes ?? null
  )
  const offered = changesOffered(kind ? [kind] : listens ? [] : kinds)
  // One the rule has stays on offer, or it couldn't be taken off.
  const shownChanges = [...new Set([...offered, ...(rule?.changes ?? [])])]
  const changes =
    picked?.filter((c) => shownChanges.includes(c)) ?? offered.slice(0, 1)

  // The agent looks at a picture, so only at what comes from a monitor that finds some.
  const photos =
    ruleKinds.sources.includes(PHOTO) &&
    (listens ? kind?.media === true : kinds.some((k) => k.media))
  const sources = sourcesFor(ruleKinds, listens).filter(
    (s) => photos || s !== PHOTO
  )
  const startable = recipes.filter((r) => r.enabled)
  const [recipeName, setRecipeName] = React.useState(rule?.recipe ?? "")
  const agent = rule
    ? rule.action === "agent"
    : photos && (recipeName === AGENT || startable.length === 0)
  const recipe = agent
    ? undefined
    : rule
      ? recipes.find((r) => r.name === rule.recipe)
      : (startable.find((r) => r.name === recipeName) ??
        usualRecipe(startable, sources))
  const schema = recipe?.input_schema ?? {}
  const taking = agent ? [SUBJECT] : textFields(schema)
  // One the rule has stays on offer when it is off: frames go there again once it is back on.
  const engines = (recipe?.tools ?? []).filter(
    (t) =>
      t.adapter.startsWith("revimg_") &&
      (t.enabled || listOf(rule?.input[ENGINES]).includes(t.adapter))
  )
  const asksEngines = ENGINES in ((schema.properties as object) ?? {})

  const [chosen, setChosen] = React.useState<Record<string, Chosen>>(() => {
    if (!rule) return {}
    const fixed = Object.keys(rule.input).filter((f) => taking.includes(f))
    const take = {
      ...rule.take,
      ...Object.fromEntries(
        fixed.filter((f) => rule.input[f] !== null).map((f) => [f, FIXED])
      ),
    }
    return { [rule.recipe ?? AGENT]: { take, input: rule.input } }
  })
  const key = agent ? AGENT : (recipe?.name ?? "")
  const now: Chosen = chosen[key] ?? {
    take: agent ? { [SUBJECT]: PHOTO } : usualTake(taking, sources),
    input: defaultsOf(schema),
  }
  const change = (next: Partial<Chosen>) =>
    setChosen((all) => ({ ...all, [key]: { ...now, ...next } }))
  // Another monitor may not have what was chosen before.
  const sourceOf = (field: string) => {
    const source = now.take[field] ?? ""
    return source === FIXED || sources.includes(source) ? source : ""
  }
  const take = Object.fromEntries(
    taking
      .map((f) => [f, sourceOf(f)] as const)
      .filter(([, s]) => s !== "" && s !== FIXED)
  )
  const input = Object.fromEntries(
    Object.entries(now.input).filter(
      ([f]) => !taking.includes(f) || sourceOf(f) === FIXED
    )
  )

  const [typed, setLimits] = React.useState(() =>
    rule
      ? {
          run: String(rule.run_usd),
          starts: String(rule.day_starts),
          day: String(rule.day_usd),
        }
      : null
  )
  const limits = typed ?? (agent ? AGENT_LIMITS : DEFAULT_LIMITS)
  const run = amount(limits.run, ruleKinds.max_run_usd)
  const starts = parseCount(limits.starts)
  const day = amount(limits.day, ruleKinds.max_day_usd)
  const wrong = {
    run_usd:
      run === null
        ? `An amount from 0 to ${ruleKinds.max_run_usd.toLocaleString("en")}`
        : null,
    day_starts:
      starts === null || starts < 1 || starts > ruleKinds.max_day_starts
        ? `A whole number from 1 to ${ruleKinds.max_day_starts}`
        : null,
    day_usd:
      day === null
        ? `An amount from 0 to ${ruleKinds.max_day_usd.toLocaleString("en")}`
        : run !== null && day < run
          ? "At least what one start may spend"
          : null,
  }

  const title = agent
    ? actionTitle({ action: "agent", recipe: null })
    : (recipe?.title ?? "")
  const shownName =
    name ?? (listens ? `${title}: ${listens.name}` : title).slice(0, 200)

  const done = (saved: RuleOut, said: string) => {
    void invalidateRules(queryClient)
    toast.success(said)
    onClose()
    void navigate({ to: "/monitors", search: { rule: saved.id } })
  }
  const create = useMutation({
    ...createRuleMutation(),
    onSuccess: (r) => done(r, "Rule saved. It is off until you turn it on."),
  })
  const update = useMutation({
    ...updateRuleMutation(),
    onSuccess: (r) => done(r, "Rule changed"),
  })
  const error = create.error ?? update.error
  const errors = error instanceof ApiError ? error.fieldErrors() : {}
  // Those whose field isn't in the form are said below it.
  const inForm = new Set([
    ...Object.keys((schema.properties as object) ?? {}),
    ...taking,
    ...Object.keys(wrong),
    "name",
    "changes",
  ])
  const others = Object.entries(errors).filter(([field]) => !inForm.has(field))
  const edit = <T,>(set: (value: T) => void) => {
    return (value: T) => {
      create.reset()
      update.reset()
      set(value)
    }
  }

  const caseId = "rule" in target ? target.rule.case_id : target.caseId
  const ready =
    (agent || recipe) &&
    changes.length > 0 &&
    !Object.values(wrong).some(Boolean) &&
    run !== null &&
    starts !== null &&
    day !== null
  const submit = () => {
    if (!ready) return
    const same = {
      name: shownName,
      changes,
      input,
      take,
      run_usd: run,
      day_starts: starts,
      day_usd: day,
    }
    if (rule) update.mutate({ path: { rule_id: rule.id }, body: same })
    else
      create.mutate({
        body: {
          ...same,
          case_id: caseId,
          monitor_id: listens?.id ?? null,
          ...(agent
            ? { action: "agent" as const }
            : { action: "recipe" as const, recipe: key }),
        },
      })
  }

  const monitorInput = listens?.input
  const sample =
    example && changeTaken(example, changes, Object.values(take), monitorInput)
  const first =
    example && changesOf(example).find((c) => changes.includes(c.change))

  if (!agent && !recipe)
    return (
      <p className="text-muted-foreground">
        {rule
          ? `The recipe ${rule.recipe} is no longer there, so this rule can only be turned off or deleted.`
          : "No recipe can start now: the tools they begin with are off. Turn one on under Adapter health."}
      </p>
    )
  return (
    <form
      aria-label={rule ? "Change the rule" : "New rule"}
      className="flex flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        // Inside another screen's form a dialog's submit would reach that one too.
        event.stopPropagation()
        submit()
      }}
    >
      <Field data-invalid={Boolean(errors.name)}>
        <FieldLabel htmlFor="rule-name">Name</FieldLabel>
        <Input
          id="rule-name"
          value={shownName}
          maxLength={200}
          required
          onChange={(e) => edit(setName)(e.target.value)}
        />
        {errors.name ? <FieldError>{errors.name}</FieldError> : null}
      </Field>

      <Field>
        <FieldLabel htmlFor={rule ? undefined : "rule-monitor"}>
          When this finds something
        </FieldLabel>
        {rule || !monitor ? (
          <p>
            {rule?.monitor_name ?? listens?.name ?? "Any monitor of the case"}
          </p>
        ) : (
          <select
            id="rule-monitor"
            value={any ? "any" : "this"}
            onChange={(e) => edit(setAny)(e.target.value === "any")}
            className={SELECT}
          >
            <option value="this">{monitor.name}</option>
            <option value="any">Any monitor of the case</option>
          </select>
        )}
        {shownChanges.length > 1 ? (
          <Checks
            label="What it looks at"
            options={shownChanges.map((c) => ({
              value: c,
              label: changeText(c, kind?.nouns),
            }))}
            chosen={changes}
            onChange={edit(setPicked)}
          />
        ) : (
          <FieldDescription>
            {changeText(shownChanges[0], kind?.nouns)}
          </FieldDescription>
        )}
        {errors.changes || changes.length === 0 ? (
          <FieldError>{errors.changes ?? "Choose what it looks at"}</FieldError>
        ) : null}
      </Field>

      <Field>
        <FieldLabel htmlFor={rule ? undefined : "rule-recipe"}>
          Start
        </FieldLabel>
        {rule ? (
          <p>{title}</p>
        ) : (
          <select
            id="rule-recipe"
            value={key}
            onChange={(e) => edit(setRecipeName)(e.target.value)}
            className={SELECT}
          >
            {startable.map((r) => (
              <option key={r.name} value={r.name}>
                {r.title}
              </option>
            ))}
            <option value={AGENT} disabled={!photos}>
              {photos
                ? "Geolocation agent"
                : "Geolocation agent (needs a monitor that finds photos)"}
            </option>
          </select>
        )}
        {agent ? (
          <FieldDescription>
            Works out where one new photo of each alert was taken, and passes
            over photos a rule had located before. It sees the photo and nothing
            the post says, and still asks you before it uses outside tools.
          </FieldDescription>
        ) : recipe ? (
          <FieldDescription>{recipe.summary}</FieldDescription>
        ) : null}
      </Field>

      {taking.map((field) => {
        const { label, required } = agent
          ? { label: "Picture", required: true }
          : fieldOf(schema, field)
        const source = sourceOf(field)
        const id = `take-${field}`
        const from = sample ?? first
        const value =
          from && source && source !== FIXED
            ? readSource(source, from, monitorInput)
            : null
        return (
          <Field key={field} data-invalid={Boolean(errors[field])}>
            <FieldLabel htmlFor={id}>{label}</FieldLabel>
            <select
              id={id}
              value={source}
              required={required}
              onChange={(e) =>
                edit(change)({ take: { ...now.take, [field]: e.target.value } })
              }
              className={SELECT}
            >
              <option value="">
                {required ? "Choose where it comes from" : "Leave empty"}
              </option>
              <optgroup label="From the alert">
                {(agent
                  ? // A rule made through the API may take the file itself.
                    [...new Set([PHOTO, sourceOf(SUBJECT)])].filter(Boolean)
                  : sourcesOfField(field, sources)
                ).map((s) => (
                  <option key={s} value={s}>
                    {sourceText(s)}
                  </option>
                ))}
              </optgroup>
              {agent ? null : (
                <option value={FIXED}>The same every time</option>
              )}
            </select>
            {source === FIXED ? (
              <Input
                aria-label={`${label}, every time`}
                required
                value={String(now.input[field] ?? "")}
                onChange={(e) =>
                  edit(change)({
                    input: { ...now.input, [field]: e.target.value },
                  })
                }
              />
            ) : null}
            {errors[field] ? <FieldError>{errors[field]}</FieldError> : null}
            {example && value ? (
              <FieldDescription className="break-words">
                In the alert of <Time value={example.ts} />:{" "}
                {source === PHOTO ? (
                  <img
                    src={`/api/evidence/${value}/content?case_id=${encodeURIComponent(caseId)}`}
                    alt="The photo it would take"
                    className="mt-1.5 max-h-32 rounded-md bg-media"
                  />
                ) : (
                  <span className="font-medium text-foreground">{value}</span>
                )}
              </FieldDescription>
            ) : null}
          </Field>
        )
      })}
      {example && first && !sample ? (
        <p role="note" className="text-sm text-text-secondary">
          Nothing in the alert of <Time value={example.ts} /> has all of this,
          so the rule would have started nothing on it.
        </p>
      ) : null}

      {asksEngines ? (
        <Field data-invalid={Boolean(errors[ENGINES])}>
          <Checks
            label="Search engines"
            options={engines.map((t) => ({
              value: t.adapter,
              label: t.enabled ? t.title : `${t.title} (off now)`,
            }))}
            chosen={listOf(now.input[ENGINES])}
            onChange={(next) =>
              edit(change)({ input: { ...now.input, [ENGINES]: next } })
            }
          />
          <FieldDescription>
            {engines.length
              ? "Frames of the video are sent to these."
              : "None is on. Turn one on under Adapter health."}
          </FieldDescription>
          {errors[ENGINES] ? <FieldError>{errors[ENGINES]}</FieldError> : null}
        </Field>
      ) : null}
      <SchemaForm
        key={key}
        caseId={caseId}
        schema={withoutFields(schema, [...taking, ENGINES])}
        values={now.input}
        errors={errors}
        onChange={(next) => edit(change)({ input: next })}
      />

      <fieldset className="flex flex-col gap-3 border-t pt-4">
        <legend className="sr-only">Limits</legend>
        <div className="grid gap-4 sm:grid-cols-3">
          {(
            [
              ["run", "run_usd", "AI per start, $"],
              ["starts", "day_starts", "Starts a day"],
              ["day", "day_usd", "AI a day, $"],
            ] as const
          ).map(([part, field, label]) => {
            const problem = wrong[field] ?? errors[field]
            return (
              <Field key={field} data-invalid={Boolean(problem)}>
                <FieldLabel htmlFor={`rule-${field}`}>{label}</FieldLabel>
                <Input
                  id={`rule-${field}`}
                  inputMode={part === "starts" ? "numeric" : "decimal"}
                  aria-invalid={Boolean(problem)}
                  value={limits[part]}
                  onChange={(e) =>
                    edit(setLimits)({ ...limits, [part]: e.target.value })
                  }
                />
                {problem ? <FieldError>{problem}</FieldError> : null}
              </Field>
            )
          })}
        </div>
        <FieldDescription>
          {ready
            ? `At most ${starts} ${starts === 1 ? "start" : "starts"} and ${dollars.format(day)} a day. `
            : null}
          A day ends at midnight UTC. What comes in over a limit isn't made up
          for later.
        </FieldDescription>
      </fieldset>

      {error ? (
        <div role="alert" className="text-destructive">
          <p>{errorMessage(error)}</p>
          {others.map(([field, why]) => (
            <p key={field}>{why}</p>
          ))}
        </div>
      ) : null}
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onClose}>
          Cancel
        </Button>
        <Button
          type="submit"
          disabled={!ready || create.isPending || update.isPending}
        >
          Save
        </Button>
      </DialogFooter>
    </form>
  )
}

/** Dollars as typed, within the server's limit. */
function amount(typed: string, max: number): number | null {
  const n = parseDollars(typed)
  return n !== null && n <= max ? n : null
}

const listOf = (value: unknown): string[] =>
  Array.isArray(value) ? value.map(String) : []

function fieldOf(schema: Record<string, unknown>, field: string) {
  const properties = (schema.properties ?? {}) as Record<
    string,
    { title?: string }
  >
  const required = schema.required
  return {
    label: properties[field]?.title ?? field,
    required: Array.isArray(required) && required.includes(field),
  }
}

function Checks<T extends string>({
  label,
  options,
  chosen,
  onChange,
}: {
  label: string
  options: { value: T; label: string }[]
  chosen: T[]
  onChange: (next: T[]) => void
}) {
  const id = React.useId()
  return (
    <div role="group" aria-labelledby={id} className="flex flex-col gap-1.5">
      <span id={id} className="text-base font-medium">
        {label}
      </span>
      {options.map((o) => (
        <label key={o.value} className="flex items-center gap-2.5">
          <input
            type="checkbox"
            className="size-4 shrink-0 accent-primary"
            checked={chosen.includes(o.value)}
            onChange={(e) =>
              onChange(
                e.target.checked
                  ? [...chosen, o.value]
                  : chosen.filter((v) => v !== o.value)
              )
            }
          />
          {o.label}
        </label>
      ))}
    </div>
  )
}
