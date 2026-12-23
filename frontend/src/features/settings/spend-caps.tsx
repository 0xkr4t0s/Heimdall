import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  clearSpendLimitsMutation,
  getAiUsageOptions,
  getAiUsageQueryKey,
  setSpendLimitsMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AiUsageOut, SpendLimits } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { usedAgainstCap } from "@/features/case-ai/ai-usage"

type Form = {
  /** The model the prices are for: another one can be chosen while this is open. */
  model: string
  case_tokens: string
  day_tokens: string
  case_usd: string
  day_usd: string
  input: string
  output: string
}

const show = (n: number | null | undefined) => (n == null ? "" : String(n))

function toForm(usage: AiUsageOut): Form {
  const limits = usage.limits
  const price = limits.prices?.[usage.hosted_model]
  return {
    model: usage.hosted_model,
    case_tokens: show(limits.case_tokens),
    day_tokens: show(limits.day_tokens),
    case_usd: show(limits.case_usd),
    day_usd: show(limits.day_usd),
    input: show(price?.input),
    output: show(price?.output),
  }
}

/** Empty means no cap; anything else must be a number that isn't negative. */
function parse(value: string, whole: boolean): number | null | undefined {
  const text = value.trim().replaceAll(",", "")
  if (!text) return null
  const n = Number(text)
  if (!Number.isFinite(n) || n < 0 || (whole && !Number.isInteger(n)))
    return undefined
  return n
}

/** AI-011: caps per case and per day on hosted AI use, and the price that turns tokens into dollars. */
export function SpendCapsField() {
  const queryClient = useQueryClient()
  const usage = useQuery(getAiUsageOptions())
  const [form, setForm] = React.useState<Form | null>(null)
  const [problem, setProblem] = React.useState<string | null>(null)
  const done = (next?: AiUsageOut) => {
    setForm(null)
    setProblem(null)
    if (next) queryClient.setQueryData(getAiUsageQueryKey(), next)
    else void queryClient.invalidateQueries({ queryKey: getAiUsageQueryKey() })
  }
  const save = useMutation({ ...setSpendLimitsMutation(), onSuccess: done })
  const clear = useMutation({
    ...clearSpendLimitsMutation(),
    onSuccess: () => done(),
  })

  if (usage.isError)
    return <p className="text-destructive">Couldn't load the AI spend.</p>
  if (!usage.data) return <Skeleton className="h-24" />
  const data = usage.data
  const fresh = toForm(data)
  const values =
    form && form.model !== fresh.model
      ? {
          ...form,
          model: fresh.model,
          input: fresh.input,
          output: fresh.output,
        }
      : (form ?? fresh)
  const set = (key: keyof Form) => ({
    value: values[key],
    onChange: (event: React.ChangeEvent<HTMLInputElement>) =>
      setForm({ ...values, [key]: event.target.value }),
  })

  const submit = (event: React.FormEvent) => {
    event.preventDefault()
    const caps = {
      case_tokens: parse(values.case_tokens, true),
      day_tokens: parse(values.day_tokens, true),
      case_usd: parse(values.case_usd, false),
      day_usd: parse(values.day_usd, false),
    }
    const input = parse(values.input, false)
    const output = parse(values.output, false)
    if (
      Object.values(caps).includes(undefined) ||
      input === undefined ||
      output === undefined
    ) {
      setProblem(
        "Enter numbers that aren't negative; tokens are whole numbers."
      )
      return
    }
    if ((input === null) !== (output === null)) {
      setProblem("Give both prices, or neither.")
      return
    }
    // Prices of other models (set in the environment or by an earlier save) are kept.
    const prices = { ...(data.limits.prices ?? {}) }
    if (input === null || output === null) delete prices[data.hosted_model]
    else prices[data.hosted_model] = { input, output }
    setProblem(null)
    save.mutate({ body: { ...caps, prices } as SpendLimits })
  }

  const today = usedAgainstCap(data.day, data.limits, "day")
  return (
    <FieldSet className="border-t pt-4">
      <FieldLegend variant="label">Spend caps</FieldLegend>
      <FieldDescription>
        Once a cap is reached, AI runs fail before anything is sent to the
        Claude API or the provider you chose, autopilot included. Token caps
        count input plus output; dollar caps don't count subscriptions. The
        local model is counted but never stopped. Leave a field empty for no
        cap. The day runs from midnight UTC.
      </FieldDescription>
      <p>
        Today, all cases: {today.text}
        {data.day.pending_calls > 0
          ? ` (${data.day.pending_calls} call${data.day.pending_calls === 1 ? "" : "s"} still counted as an estimate)`
          : ""}
        .
      </p>
      {data.blocked ? (
        <p role="alert" className="text-destructive">
          AI runs are stopped: {data.blocked}.
        </p>
      ) : null}
      <form className="flex flex-col gap-4" onSubmit={submit}>
        <div className="grid gap-4 sm:grid-cols-2">
          <NumberField
            id="cap-case-tokens"
            label="Tokens per case"
            placeholder="No cap"
            {...set("case_tokens")}
          />
          <NumberField
            id="cap-day-tokens"
            label="Tokens per day"
            placeholder="No cap"
            {...set("day_tokens")}
          />
          <NumberField
            id="cap-case-usd"
            label="US dollars per case"
            placeholder="No cap"
            {...set("case_usd")}
          />
          <NumberField
            id="cap-day-usd"
            label="US dollars per day"
            placeholder="No cap"
            {...set("day_usd")}
          />
          <NumberField
            id="price-input"
            label={`${data.hosted_model} input, $ per million tokens`}
            placeholder="No price"
            {...set("input")}
          />
          <NumberField
            id="price-output"
            label={`${data.hosted_model} output, $ per million tokens`}
            placeholder="No price"
            {...set("output")}
          />
        </div>
        <FieldDescription>
          Prices turn tokens into dollars: without them cost isn't shown, and a
          dollar cap can't be set.{" "}
          {data.limits_source === "environment"
            ? "These values come from the environment (HEIMDALL_AI__CAP_*); saving here takes over."
            : "These values were saved here and replace the environment's."}
        </FieldDescription>
        {problem || save.isError ? (
          <FieldError>{problem ?? errorMessage(save.error)}</FieldError>
        ) : null}
        <div className="flex flex-wrap gap-2">
          <Button type="submit" disabled={save.isPending}>
            Save caps
          </Button>
          {data.limits_source === "settings" ? (
            <Button
              type="button"
              variant="outline"
              disabled={clear.isPending}
              onClick={() => clear.mutate({})}
            >
              Use the environment's
            </Button>
          ) : null}
        </div>
        {clear.isError ? (
          <p className="text-destructive">{errorMessage(clear.error)}</p>
        ) : null}
      </form>
    </FieldSet>
  )
}

function NumberField({
  id,
  label,
  ...input
}: {
  id: string
  label: string
} & React.ComponentProps<typeof Input>) {
  return (
    <Field>
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <Input id={id} inputMode="decimal" className="font-mono" {...input} />
    </Field>
  )
}
