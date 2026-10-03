import * as React from "react"

import { PageHeader } from "@/components/page-header"
import { useTheme, type Theme } from "@/components/theme-provider"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "@/components/ui/field"
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group"
import {
  getDefaultDensity,
  setDefaultDensity,
  type Density,
} from "@/hooks/use-density"
import { readPreference, writePreference } from "@/lib/preferences"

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

// UI-005 and docs/12-ui-design.md §3–5. AI, API key and network-route sections arrive with their APIs.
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
          <h2 id="appearance" className="text-[17px] font-semibold">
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
      </div>
    </>
  )
}
