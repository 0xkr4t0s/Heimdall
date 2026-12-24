import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  clearAnthropicKeyMutation,
  getAiStatusOptions,
  getAiStatusQueryKey,
  setAnthropicKeyMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AiStatus, HostedProviderStatus } from "@/api/gen/types.gen"
import { PageHeader } from "@/components/page-header"
import { useTheme, type Theme } from "@/components/theme-provider"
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
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group"
import { Skeleton } from "@/components/ui/skeleton"
import {
  getDefaultDensity,
  setDefaultDensity,
  type Density,
} from "@/hooks/use-density"
import { readPreference, writePreference } from "@/lib/preferences"

import { AiPlansField } from "./ai-plans"
import { AssistantsSection } from "./assistants"
import { LocalHelperSection } from "./local-helper"
import { MapStreamingSection } from "./map-streaming"
import { PlateServicesSection } from "./plate-services"
import { SpendCapsField } from "./spend-caps"

type Option<T extends string> = {
  value: T
  label: string
  description?: string
}

function ChoiceGroup<T extends string>({
  name,
  legend,
  description,
  value,
  options,
  onChange,
}: {
  name: string
  legend: string
  description?: string
  value: T
  options: Option<T>[]
  onChange: (value: T) => void
}) {
  return (
    <FieldSet>
      <FieldLegend variant="label">{legend}</FieldLegend>
      {description ? <FieldDescription>{description}</FieldDescription> : null}
      <RadioGroup
        name={name}
        value={value}
        onValueChange={(next) => onChange(next as T)}
        className="flex flex-wrap gap-2"
      >
        {options.map((option) => {
          const id = `${name}-${option.value}`
          return (
            <FieldLabel
              key={option.value}
              htmlFor={id}
              className="min-w-[180px] flex-1"
            >
              <Field orientation="horizontal">
                <RadioGroupItem id={id} value={option.value} />
                <FieldContent>
                  <span className="font-medium">{option.label}</span>
                  {option.description ? (
                    <FieldDescription>{option.description}</FieldDescription>
                  ) : null}
                </FieldContent>
              </Field>
            </FieldLabel>
          )
        })}
      </RadioGroup>
    </FieldSet>
  )
}

type TimeDisplay = "local" | "utc"

// UI-005 and docs/12-ui-design.md §3–5, AI-006. API key and network-route sections arrive with their APIs.
export function SettingsPage() {
  const { theme, setTheme } = useTheme()
  const [density, setDensity] = React.useState<Density>(getDefaultDensity)
  const [time, setTime] = React.useState<TimeDisplay>(() =>
    readPreference("time-display") === "utc" ? "utc" : "local"
  )

  return (
    <>
      <PageHeader title="Settings" />
      <div className="w-full max-w-[1000px] px-6 py-7 md:px-10">
        <section
          aria-labelledby="appearance"
          className="flex flex-col gap-6 rounded-xl border bg-card p-6"
        >
          <h2 id="appearance" className="text-lg font-semibold">
            Appearance
          </h2>
          <ChoiceGroup<Theme>
            name="theme"
            legend="Theme"
            value={theme}
            onChange={setTheme}
            options={[
              {
                value: "system",
                label: "Match system",
                description: "Follows your OS light or dark setting",
              },
              { value: "light", label: "Light" },
              { value: "dark", label: "Dark" },
            ]}
          />
          <ChoiceGroup<Density>
            name="density"
            legend="Default density"
            description="Each screen remembers its own choice once you change it there."
            value={density}
            onChange={(next) => {
              setDefaultDensity(next)
              setDensity(next)
            }}
            options={[
              {
                value: "comfortable",
                label: "Comfortable",
                description: "Larger media and spacing",
              },
              {
                value: "console",
                label: "Console",
                description: "Three panes, run log, key hints",
              },
            ]}
          />
          <ChoiceGroup<TimeDisplay>
            name="time"
            legend="Times"
            value={time}
            onChange={(next) => {
              writePreference("time-display", next)
              setTime(next)
            }}
            options={[
              { value: "local", label: "Local time, UTC on hover" },
              { value: "utc", label: "UTC everywhere" },
            ]}
          />
        </section>
        <MapStreamingSection />
        <AiSection />
        <PlateServicesSection />
        <AssistantsSection />
        <LocalHelperSection />
      </div>
    </>
  )
}

// AI-006, ADR-0010: which LLM providers are configured. Key values never reach the UI (NFR-008);
// the Anthropic key can be entered here, write-only (ADR-0028).
function AiSection() {
  const status = useQuery(getAiStatusOptions())
  return (
    <section
      aria-labelledby="ai"
      className="mt-6 flex flex-col gap-4 rounded-xl border bg-card p-6"
    >
      <h2 id="ai" className="text-lg font-semibold">
        AI
      </h2>
      <p className="text-muted-foreground">
        Each case chooses which of these may see its material, on its overview.
        New cases use the Claude API, or the provider you choose below.
      </p>
      {status.data ? (
        <dl className="grid gap-4 sm:grid-cols-2">
          {providerRows(status.data).map((row) => (
            <div key={row.name} className="flex flex-col gap-1">
              <dt className="font-medium">{row.name}</dt>
              <dd className="text-muted-foreground">
                <span className={row.ok ? "text-success" : undefined}>
                  {row.state}
                </span>
                {row.detail ? <> · {row.detail}</> : null}
              </dd>
            </div>
          ))}
        </dl>
      ) : status.isError ? (
        <p className="text-destructive">Couldn't load the AI status.</p>
      ) : (
        <Skeleton className="h-12" />
      )}
      {status.data ? <AnthropicKeyField hosted={status.data.hosted} /> : null}
      <AiPlansField />
      <SpendCapsField />
    </section>
  )
}

// ADR-0028: write-only. Once saved, only the key's last 4 characters come back.
function AnthropicKeyField({ hosted }: { hosted: HostedProviderStatus }) {
  const queryClient = useQueryClient()
  const [editing, setEditing] = React.useState(false)
  const [value, setValue] = React.useState("")
  const done = (next?: AiStatus) => {
    setValue("")
    setEditing(false)
    save.reset() // drop the key from the mutation cache
    if (next) queryClient.setQueryData(getAiStatusQueryKey(), next)
    else void queryClient.invalidateQueries({ queryKey: getAiStatusQueryKey() })
  }
  const save = useMutation({ ...setAnthropicKeyMutation(), onSuccess: done })
  const clear = useMutation({
    ...clearAnthropicKeyMutation(),
    onSuccess: () => done(),
  })
  const stored = hosted.api_key_source === "settings"
  const showForm = hosted.key_storage_ready && (editing || !stored)

  let current: string
  if (stored) {
    current = hosted.api_key_hint
      ? `A key ending in ${hosted.api_key_hint} was entered here.`
      : "A key was entered here."
  } else if (hosted.api_key_source === "environment") {
    current =
      "Using the key from the environment (HEIMDALL_AI__ANTHROPIC_API_KEY). A key entered here takes over."
  } else {
    current = "No key yet."
  }

  return (
    <FieldSet className="border-t pt-4">
      <FieldLegend variant="label">Anthropic API key</FieldLegend>
      <FieldDescription>
        {current} The key is stored encrypted and can't be shown again, only
        replaced or removed.
      </FieldDescription>
      {hosted.api_key_problem ? (
        <p className="text-destructive">{hosted.api_key_problem}</p>
      ) : null}
      {!hosted.key_storage_ready ? (
        <p className="text-muted-foreground">
          To enter a key here, set HEIMDALL_SECRETS_KEY in deploy/.env (
          <code>heimdall secrets-key</code> makes one) and restart Heimdall.
        </p>
      ) : null}
      {showForm ? (
        <form
          className="flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault()
            save.mutate({ body: { api_key: value } })
          }}
        >
          <Field data-invalid={save.isError || undefined}>
            <FieldLabel htmlFor="anthropic-key" className="sr-only">
              New Anthropic API key
            </FieldLabel>
            <div className="flex flex-wrap gap-2">
              <Input
                id="anthropic-key"
                type="password"
                autoComplete="new-password"
                spellCheck={false}
                placeholder="sk-ant-…"
                value={value}
                onChange={(event) => setValue(event.target.value)}
                className="min-w-[240px] flex-1 font-mono"
              />
              <Button type="submit" disabled={!value.trim() || save.isPending}>
                Save key
              </Button>
              {stored ? (
                <Button
                  type="button"
                  variant="ghost"
                  onClick={() => {
                    setValue("")
                    setEditing(false)
                    save.reset()
                  }}
                >
                  Cancel
                </Button>
              ) : null}
            </div>
            {save.isError ? (
              <FieldError>{errorMessage(save.error)}</FieldError>
            ) : null}
          </Field>
        </form>
      ) : null}
      {stored && !showForm ? (
        <div className="flex flex-wrap gap-2">
          {hosted.key_storage_ready ? (
            <Button variant="outline" onClick={() => setEditing(true)}>
              Replace key
            </Button>
          ) : null}
          <Button
            variant="outline"
            disabled={clear.isPending}
            onClick={() => clear.mutate({})}
          >
            Remove key
          </Button>
        </div>
      ) : null}
      {clear.isError ? (
        <p className="text-destructive">{errorMessage(clear.error)}</p>
      ) : null}
    </FieldSet>
  )
}

function providerRows(s: AiStatus) {
  const hosted = s.hosted
  return [
    {
      name: "Claude API",
      ok: hosted.configured,
      state: hosted.configured
        ? "Ready"
        : hosted.api_key_problem
          ? "Key can't be read"
          : !hosted.api_key_set
            ? "No API key set"
            : `Unknown network route "${hosted.route}"`,
      detail: `${hosted.model}, ${hosted.effort} effort, via ${hosted.route}`,
    },
    {
      name: "Local model (Ollama)",
      ok: s.local.configured,
      state: s.local.configured ? "Ready" : "Not set up",
      detail: `${s.local.model}; embeddings ${s.local.embed_model}`,
    },
  ]
}
