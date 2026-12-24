import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  chooseAiPlanMutation,
  clearAiPlanChoiceMutation,
  clearAiPlanKeyMutation,
  finishChatgptSignInMutation,
  getAiPlanModelsOptions,
  getAiPlansOptions,
  getAiPlansQueryKey,
  getAiUsageOptions,
  getAiUsageQueryKey,
  setAiPlanKeyMutation,
  signOutOfChatgptMutation,
  startChatgptSignInMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AiPlan, AiPlans } from "@/api/gen/types.gen"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import { planLabel } from "@/hooks/use-hosted-name"

import { AcceptRisk } from "./accept-risk"
import {
  HelperPlanSignIn,
  HelperPlanSignOut,
  usePlanSignIn,
} from "./helper-plan"

const STANDING: Record<
  AiPlan["standing"],
  { label: string; variant: "secondary" | "outline" | "destructive" }
> = {
  allowed: { label: "Allowed by provider", variant: "secondary" },
  unclear: { label: "Provider unclear", variant: "outline" },
  ruled_out: { label: "Provider says no", variant: "destructive" },
}

/** While a sign-in is open in another tab, look for its end this often. */
const WAITING_POLL_MS = 3000

function usePlansUpdate() {
  const queryClient = useQueryClient()
  return (next: AiPlans) => {
    queryClient.setQueryData(getAiPlansQueryKey(), next)
    // The spend caps are about the model that is in use.
    void queryClient.invalidateQueries({ queryKey: getAiUsageQueryKey() })
  }
}

function ExternalLink({
  href,
  children,
}: {
  href: string
  children: React.ReactNode
}) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noreferrer"
      className="underline underline-offset-4"
    >
      {children}
    </a>
  )
}

/** AI-017, ADR-0074 and AI-014, ADR-0060: other companies' APIs and the operator's own coding subscriptions
 * in place of the Claude API. */
export function AiPlansField() {
  const plans = useQuery({
    ...getAiPlansOptions(),
    refetchInterval: (query) =>
      query.state.data?.sign_in_waiting ? WAITING_POLL_MS : false,
  })
  const update = usePlansUpdate()
  const unchoose = useMutation({
    ...clearAiPlanChoiceMutation(),
    onSuccess: update,
  })
  const data = plans.data
  if (!data) {
    return plans.isError ? (
      <p className="border-t pt-4 text-destructive">
        Couldn't load the other AI providers.
      </p>
    ) : (
      <Skeleton className="h-24" />
    )
  }
  const chosen = data.plans.find((p) => p.id === data.choice?.plan)
  return (
    <FieldSet className="border-t pt-4">
      <FieldLegend variant="label">Other AI providers</FieldLegend>
      <FieldDescription>
        Run on another company's API, or on a coding plan you already pay for,
        instead of the Claude API. The one you choose is used by every case not
        set to the local model or off, and that case material goes to its
        company. If it stops working, AI runs stop; nothing switches back by
        itself.
      </FieldDescription>
      <div className="flex flex-wrap items-center gap-3">
        <p>
          {chosen && data.choice ? (
            <>
              Using <span className="font-medium">{planLabel(chosen)}</span>,{" "}
              {data.choice.model}, by {chosen.company}.{" "}
              <ExternalLink href={chosen.manage_url}>Manage usage</ExternalLink>
            </>
          ) : data.choice_problem ? (
            <span className="text-destructive">{data.choice_problem}</span>
          ) : (
            "Using the Claude API."
          )}
        </p>
        {data.choice || data.choice_problem ? (
          <Button
            variant="outline"
            size="sm"
            disabled={unchoose.isPending}
            onClick={() => unchoose.mutate({})}
          >
            Use the Claude API
          </Button>
        ) : null}
      </div>
      {chosen && !chosen.connected ? (
        <p className="text-destructive">
          {planLabel(chosen)} isn't connected, so AI runs are stopped. Connect
          it again or use the Claude API.
        </p>
      ) : null}
      {unchoose.isError ? (
        <p className="text-destructive">{errorMessage(unchoose.error)}</p>
      ) : null}
      {!data.key_storage_ready ? (
        <p className="text-muted-foreground">
          To connect a provider with a key or with ChatGPT, set
          HEIMDALL_SECRETS_KEY in deploy/.env (<code>heimdall secrets-key</code>{" "}
          makes one) and restart Heimdall.
        </p>
      ) : null}
      <PlanList title="APIs billed by use" billing="per_token" all={data} />
      <PlanList title="Your subscriptions" billing="subscription" all={data} />
    </FieldSet>
  )
}

function PlanList({
  title,
  billing,
  all,
}: {
  title: string
  billing: AiPlan["billing"]
  all: AiPlans
}) {
  const id = `plans-${billing}`
  return (
    <div className="flex flex-col gap-2">
      <h3 id={id} className="font-medium">
        {title}
      </h3>
      <ul
        aria-labelledby={id}
        className="flex flex-col divide-y rounded-lg border"
      >
        {all.plans
          .filter((plan) => plan.billing === billing)
          .map((plan) => (
            <PlanRow key={plan.id} plan={plan} all={all} />
          ))}
      </ul>
    </div>
  )
}

/** What the button that chooses it says. */
const chooseLabel = (plan: AiPlan) =>
  plan.billing === "per_token" ? "Use this API" : "Use this plan"

function PlanRow({ plan, all }: { plan: AiPlan; all: AiPlans }) {
  const [open, setOpen] = React.useState<"connect" | "model" | null>(null)
  const close = () => setOpen(null)
  const [leftBehind, setLeftBehind] = React.useState(false)
  const standing = STANDING[plan.standing]
  const signIn = plan.connects_with === "sign_in"
  const onHelper = plan.connects_with === "helper"
  const helper = usePlanSignIn(onHelper)
  const waiting = onHelper
    ? helper.data?.running?.plan === plan.id
    : signIn && all.sign_in_waiting
  const connecting = !plan.connected && (open === "connect" || waiting)
  // A sign-in on the operator's computer stays there: Heimdall has nothing to seal.
  const canConnect = onHelper || all.key_storage_ready
  const inUse = all.choice?.plan === plan.id
  return (
    <li className="flex flex-col gap-3 p-4" aria-label={plan.name}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium">{plan.name}</span>
        {plan.billing === "subscription" ? (
          <Badge variant={standing.variant}>{standing.label}</Badge>
        ) : null}
        <span className="text-muted-foreground">
          {plan.connected
            ? plan.account
              ? `Signed in as ${plan.account}`
              : plan.key_hint
                ? `Key ending in ${plan.key_hint}`
                : onHelper
                  ? "Signed in on your computer"
                  : "Connected"
            : "Not connected"}
        </span>
        <div className="ml-auto flex flex-wrap gap-2">
          {onHelper ? (
            <HelperPlanSignOut
              plan={plan}
              leftBehind={leftBehind}
              onLeftBehind={setLeftBehind}
            />
          ) : null}
          {plan.connected ? (
            <>
              <Button size="sm" onClick={() => setOpen("model")}>
                {inUse ? "Change model" : chooseLabel(plan)}
              </Button>
              {onHelper ? null : <Disconnect plan={plan} />}
            </>
          ) : !connecting && canConnect ? (
            <Button
              size="sm"
              variant="outline"
              onClick={() => setOpen("connect")}
            >
              Connect
            </Button>
          ) : null}
        </div>
      </div>
      <p className="text-muted-foreground">
        {plan.says}{" "}
        <ExternalLink href={plan.says_url}>Read it at the source</ExternalLink>
      </p>
      {leftBehind && !plan.connected ? (
        <p className="text-destructive">
          Heimdall no longer uses this sign-in, but the local helper isn't
          running, so the sign-in is still on your computer. Start the helper
          and press Delete sign-in.
        </p>
      ) : null}
      {plan.problem ? (
        <p className="text-destructive">
          What was saved can't be used: {plan.problem}
        </p>
      ) : null}
      {connecting && canConnect ? (
        onHelper ? (
          <HelperPlanSignIn plan={plan} onDone={close} />
        ) : signIn ? (
          <ChatGptSignIn waiting={all.sign_in_waiting} />
        ) : (
          <PlanKeyForm plan={plan} onDone={close} />
        )
      ) : null}
      {plan.connected && open === "model" ? (
        <ModelForm plan={plan} choice={all.choice} onDone={close} />
      ) : null}
    </li>
  )
}

function Disconnect({ plan }: { plan: AiPlan }) {
  const update = usePlansUpdate()
  const [unconfirmed, setUnconfirmed] = React.useState(false)
  const signOut = useMutation({
    ...signOutOfChatgptMutation(),
    onSuccess: (out) => {
      setUnconfirmed(!out.confirmed)
      update(out.plans)
    },
  })
  const clear = useMutation({ ...clearAiPlanKeyMutation(), onSuccess: update })
  const signIn = plan.connects_with === "sign_in"
  const error = signOut.error ?? clear.error
  return (
    <>
      <Button
        size="sm"
        variant="outline"
        disabled={signOut.isPending || clear.isPending}
        onClick={() =>
          signIn
            ? signOut.mutate({ body: { forget: true } })
            : clear.mutate({ path: { plan: plan.id } })
        }
      >
        {signIn ? "Sign out" : "Remove key"}
      </Button>
      {error || unconfirmed ? (
        <p className="text-destructive">
          {error ? errorMessage(error) : "OpenAI didn't confirm the sign-out."}
        </p>
      ) : null}
    </>
  )
}

// Write-only, like the Anthropic key. Where the provider doesn't clearly allow this, the switch comes first.
function PlanKeyForm({ plan, onDone }: { plan: AiPlan; onDone: () => void }) {
  const update = usePlansUpdate()
  const [value, setValue] = React.useState("")
  const [accepted, setAccepted] = React.useState(false)
  const asks = plan.standing !== "allowed"
  const save = useMutation({
    ...setAiPlanKeyMutation(),
    onSuccess: (next) => {
      setValue("")
      save.reset() // drop the key from the mutation cache
      update(next)
      onDone()
    },
  })
  const id = `plan-key-${plan.id}`
  return (
    <form
      className="flex flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({
          path: { plan: plan.id },
          body: { api_key: value, accept_risk: accepted },
        })
      }}
    >
      {asks ? (
        <AcceptRisk plan={plan} checked={accepted} onChange={setAccepted} />
      ) : null}
      <Field data-invalid={save.isError || undefined}>
        <FieldLabel htmlFor={id}>{plan.name} key</FieldLabel>
        <div className="flex flex-wrap gap-2">
          <Input
            id={id}
            type="password"
            autoComplete="new-password"
            spellCheck={false}
            value={value}
            onChange={(event) => setValue(event.target.value)}
            className="min-w-[240px] flex-1 font-mono"
          />
          <Button
            type="submit"
            disabled={!value.trim() || (asks && !accepted) || save.isPending}
          >
            Save key
          </Button>
          <Button type="button" variant="ghost" onClick={onDone}>
            Cancel
          </Button>
        </div>
        {save.isError ? (
          <FieldError>{errorMessage(save.error)}</FieldError>
        ) : null}
      </Field>
    </form>
  )
}

function ChatGptSignIn({ waiting }: { waiting: boolean }) {
  const queryClient = useQueryClient()
  const update = usePlansUpdate()
  const [address, setAddress] = React.useState("")
  const start = useMutation({
    ...startChatgptSignInMutation(),
    onSuccess: () =>
      queryClient.invalidateQueries({ queryKey: getAiPlansQueryKey() }),
  })
  const finish = useMutation({
    ...finishChatgptSignInMutation(),
    onSuccess: (next) => {
      setAddress("")
      finish.reset() // the address holds a one-time code
      update(next)
    },
  })
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-3">
        {start.data ? (
          <ExternalLink href={start.data.url}>
            Open the ChatGPT sign-in
          </ExternalLink>
        ) : null}
        <Button
          size="sm"
          variant={start.data ? "ghost" : "default"}
          disabled={start.isPending}
          onClick={() => start.mutate({})}
        >
          {start.data || waiting ? "Start again" : "Continue with ChatGPT"}
        </Button>
      </div>
      {start.isError ? (
        <p className="text-destructive">{errorMessage(start.error)}</p>
      ) : null}
      {start.data || waiting ? (
        <form
          onSubmit={(event) => {
            event.preventDefault()
            finish.mutate({ body: { address } })
          }}
        >
          <Field data-invalid={finish.isError || undefined}>
            <FieldLabel htmlFor="chatgpt-address">
              Address after signing in
            </FieldLabel>
            <FieldDescription>
              {start.data && !start.data.returns_here
                ? "Your browser will end on a page at 127.0.0.1 that doesn't load. Copy its whole address and paste it here."
                : "Only needed if the page after signing in doesn't load: copy its whole address and paste it here."}
            </FieldDescription>
            <div className="flex flex-wrap gap-2">
              <Input
                id="chatgpt-address"
                autoComplete="off"
                spellCheck={false}
                value={address}
                onChange={(event) => setAddress(event.target.value)}
                className="min-w-[240px] flex-1 font-mono"
              />
              <Button
                type="submit"
                variant="outline"
                disabled={!address.trim() || finish.isPending}
              >
                Finish sign-in
              </Button>
            </div>
            {finish.isError ? (
              <FieldError>{errorMessage(finish.error)}</FieldError>
            ) : null}
          </Field>
        </form>
      ) : null}
    </div>
  )
}

type Price = { input: string; output: string }

const PRICE_PROBLEM = "Give both prices as numbers, or neither."

/** Null for no price, undefined for one that can't be read. */
function readPrice(price: Price) {
  const [input, output] = [price.input.trim(), price.output.trim()]
  if (!input && !output) return null
  const read = { input: Number(input), output: Number(output) }
  const good = (n: number) => Number.isFinite(n) && n >= 0
  return input && output && good(read.input) && good(read.output)
    ? read
    : undefined
}

function ModelForm({
  plan,
  choice,
  onDone,
}: {
  plan: AiPlan
  choice: AiPlans["choice"]
  onDone: () => void
}) {
  const update = usePlansUpdate()
  const current = choice?.plan === plan.id ? choice : null
  const [model, setModel] = React.useState(current?.model ?? "")
  const [vision, setVision] = React.useState(current?.vision ?? false)
  const [hears, setHears] = React.useState(current?.hears ?? false)
  const perToken = plan.billing === "per_token"
  const usage = useQuery({ ...getAiUsageOptions(), enabled: perToken })
  // Typed here; before that, what the price table has for the model.
  const [typed, setTyped] = React.useState<Price | null>(null)
  const known = usage.data?.limits.prices?.[model.trim()]
  const price = typed ?? {
    input: known ? String(known.input) : "",
    output: known ? String(known.output) : "",
  }
  const [problem, setProblem] = React.useState<string | null>(null)
  const models = useQuery({
    ...getAiPlanModelsOptions({ path: { plan: plan.id } }),
    retry: false,
    staleTime: 60_000,
  })
  const choose = useMutation({
    ...chooseAiPlanMutation(),
    onSuccess: (next) => {
      update(next)
      onDone()
    },
  })
  const id = `plan-model-${plan.id}`
  return (
    <form
      className="flex flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        const body = {
          plan: plan.id,
          model: model.trim(),
          vision,
          ...(plan.takes_sound ? { hears } : {}),
        }
        if (!perToken) {
          choose.mutate({ body })
          return
        }
        const read = readPrice(price)
        setProblem(read === undefined ? PRICE_PROBLEM : null)
        if (read !== undefined)
          choose.mutate({ body: { ...body, price: read } })
      }}
    >
      <Field data-invalid={choose.isError || undefined}>
        <FieldLabel htmlFor={id}>Model</FieldLabel>
        <FieldDescription>
          {models.isPending
            ? "Asking for the models…"
            : models.isError
              ? `Couldn't list the models (${errorMessage(models.error)}). You can still type a model's id.`
              : "Pick one from the list or type its id."}
        </FieldDescription>
        <Input
          id={id}
          list={`${id}-list`}
          autoComplete="off"
          spellCheck={false}
          value={model}
          onChange={(event) => {
            setModel(event.target.value)
            const listed = models.data?.models.find(
              (m) => m.id === event.target.value
            )
            if (typeof listed?.vision === "boolean") setVision(listed.vision)
            if (typeof listed?.hears === "boolean") setHears(listed.hears)
            // A price typed for another model isn't this one's.
            setTyped(
              listed?.price
                ? {
                    input: String(listed.price.input),
                    output: String(listed.price.output),
                  }
                : null
            )
          }}
          className="font-mono"
        />
        <datalist id={`${id}-list`}>
          {models.data?.models.map((m) => (
            <option key={m.id} value={m.id}>
              {m.name}
            </option>
          ))}
        </datalist>
        {choose.isError ? (
          <FieldError>{errorMessage(choose.error)}</FieldError>
        ) : null}
      </Field>
      <Field orientation="horizontal">
        <Switch
          id={`${id}-vision`}
          checked={vision}
          onCheckedChange={setVision}
        />
        <FieldLabel htmlFor={`${id}-vision`} className="font-normal">
          This model can read pictures
        </FieldLabel>
      </Field>
      {plan.takes_sound ? (
        <Field orientation="horizontal">
          <Switch
            id={`${id}-hears`}
            checked={hears}
            onCheckedChange={setHears}
          />
          <FieldContent>
            <FieldLabel htmlFor={`${id}-hears`} className="font-normal">
              This model can listen to sound
            </FieldLabel>
            <FieldDescription>
              It gets a video&apos;s sound itself. Otherwise speech is written
              down on this computer first.
            </FieldDescription>
          </FieldContent>
        </Field>
      ) : (
        <FieldDescription>
          This connection takes no sound, so speech is written down on this
          computer first.
        </FieldDescription>
      )}
      {perToken ? (
        <Field data-invalid={problem !== null || undefined}>
          <div className="grid gap-4 sm:grid-cols-2">
            {(["input", "output"] as const).map((side) => (
              <Field key={side}>
                <FieldLabel htmlFor={`${id}-${side}`}>
                  {side === "input" ? "Input" : "Output"}, $ per million tokens
                </FieldLabel>
                <Input
                  id={`${id}-${side}`}
                  inputMode="decimal"
                  placeholder="No price"
                  value={price[side]}
                  onChange={(event) =>
                    setTyped({ ...price, [side]: event.target.value })
                  }
                  className="font-mono"
                />
              </Field>
            ))}
          </div>
          <FieldDescription>
            From the provider's price list. Spend caps in dollars need it: with
            such a cap and no price, AI runs are refused.
          </FieldDescription>
          {problem ? <FieldError>{problem}</FieldError> : null}
        </Field>
      ) : null}
      <div className="flex gap-2">
        <Button type="submit" disabled={!model.trim() || choose.isPending}>
          {chooseLabel(plan)}
        </Button>
        <Button type="button" variant="ghost" onClick={onDone}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
