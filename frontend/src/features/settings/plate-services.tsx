import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useLocation } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  clearPlateKeyMutation,
  listPlateServicesOptions,
  listPlateServicesQueryKey,
  setPlateKeyMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { PlateServices, PlateServiceStatus } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { countriesOf, countryName, servicesFor } from "@/features/plates/model"

const ALL = ""

/** UI-015, ADR-0073: the services that look up a number plate, by country, with a key for each. */
export function PlateServicesSection() {
  const services = useQuery(listPlateServicesOptions())
  const [country, setCountry] = React.useState(ALL)
  const section = React.useRef<HTMLElement>(null)
  // A suggestion in an investigation links here; the router looks for the hash before this has loaded.
  const asked = useLocation({ select: (l) => l.hash === "number-plates" })
  const loaded = services.data !== undefined
  React.useEffect(() => {
    if (asked && loaded) section.current?.scrollIntoView?.()
  }, [asked, loaded])

  const all = services.data?.services ?? []
  const shown = country === ALL ? all : servicesFor(all, country)
  return (
    <section
      ref={section}
      id="number-plates"
      aria-labelledby="plates"
      className="mt-6 flex flex-col gap-4 rounded-xl border bg-card p-6"
    >
      <h2 id="plates" className="text-lg font-semibold">
        Number plates
      </h2>
      <p className="text-muted-foreground">
        Services that say which vehicle has a plate: its make, model, colour and
        registration. Heimdall doesn't look up who keeps it. Keys are stored
        encrypted and can't be shown again, only replaced or removed.
      </p>
      {services.data ? (
        <>
          {services.data.key_storage_ready ? null : (
            <p className="text-muted-foreground">
              To enter keys here, set HEIMDALL_SECRETS_KEY in deploy/.env (
              <code>heimdall secrets-key</code> makes one) and restart Heimdall.
            </p>
          )}
          <Field className="max-w-xs">
            <FieldLabel htmlFor="plate-country">Country</FieldLabel>
            <select
              id="plate-country"
              value={country}
              onChange={(event) => setCountry(event.target.value)}
              className="h-9 rounded-md border border-input bg-transparent px-2.5 text-base"
            >
              <option value={ALL}>All countries</option>
              {countriesOf(all).map((code) => (
                <option key={code} value={code}>
                  {countryName(code)}
                </option>
              ))}
            </select>
          </Field>
          <ul aria-label="Number plate services" className="flex flex-col">
            {shown.map((service) => (
              <Service
                key={service.id}
                service={service}
                canStore={services.data.key_storage_ready}
              />
            ))}
          </ul>
        </>
      ) : services.isError ? (
        <p className="text-destructive">
          Couldn't load the number plate services.
        </p>
      ) : (
        <Skeleton className="h-12" />
      )}
    </section>
  )
}

function keyState(service: PlateServiceStatus): string {
  if (!service.needs_key) return "Ready, needs no key"
  if (service.key_source === "settings")
    return service.key_hint
      ? `A key ending in ${service.key_hint} was entered here`
      : "A key was entered here"
  if (service.key_source === "environment")
    return `Using the key from the environment (${service.key_env}). A key entered here takes over`
  return "No key yet"
}

function Service({
  service,
  canStore,
}: {
  service: PlateServiceStatus
  canStore: boolean
}) {
  const queryClient = useQueryClient()
  const [editing, setEditing] = React.useState(false)
  const [value, setValue] = React.useState("")
  const stop = () => {
    setValue("")
    setEditing(false)
    save.reset() // drop the key from the mutation cache
  }
  const show = (next: PlateServices) =>
    queryClient.setQueryData(listPlateServicesQueryKey(), next)
  const save = useMutation({
    ...setPlateKeyMutation(),
    onSuccess: (next) => {
      show(next)
      stop()
    },
  })
  const clear = useMutation({ ...clearPlateKeyMutation(), onSuccess: show })
  const path = { service_id: service.id }
  const stored = service.key_source === "settings"
  const change = stored ? "Replace key" : "Add key"
  const field = `plate-key-${service.id}`
  const names = service.countries.map(countryName)

  return (
    <li className="flex flex-col gap-2 border-t py-4 last:pb-0">
      <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
        <h3 className="font-medium">{service.title}</h3>
        <a
          href={service.url}
          target="_blank"
          rel="noreferrer noopener"
          className="text-accent-foreground hover:underline"
        >
          {service.needs_key ? "Get a key" : "About the register"}
          <span className="sr-only"> ({service.title})</span>
        </a>
      </div>
      {names.length > 3 ? (
        <details>
          <summary className="cursor-pointer text-muted-foreground">
            {names.length} countries
          </summary>
          <p className="mt-1">{names.sort().join(", ")}</p>
        </details>
      ) : (
        <p className="text-muted-foreground">
          {names.join(", ")}
          {service.official ? " · official register" : ""}
        </p>
      )}
      <p>{service.returns}.</p>
      <p className="text-muted-foreground">{service.terms}.</p>
      <p className={service.ready ? "text-success" : "text-muted-foreground"}>
        {keyState(service)}.
      </p>
      {service.key_problem ? (
        <p className="text-destructive">{service.key_problem}</p>
      ) : null}
      {!service.needs_key ? null : canStore && editing ? (
        <form
          onSubmit={(event) => {
            event.preventDefault()
            save.mutate({ path, body: { key: value } })
          }}
        >
          <Field data-invalid={save.isError || undefined}>
            <FieldLabel htmlFor={field}>{service.title} key</FieldLabel>
            <div className="flex flex-wrap gap-2">
              <Input
                id={field}
                type="password"
                autoComplete="new-password"
                spellCheck={false}
                autoFocus
                value={value}
                onChange={(event) => setValue(event.target.value)}
                className="min-w-[240px] flex-1 font-mono"
              />
              <Button type="submit" disabled={!value.trim() || save.isPending}>
                Save key
              </Button>
              <Button type="button" variant="ghost" onClick={stop}>
                Cancel
              </Button>
            </div>
            {save.isError ? (
              <FieldError>{errorMessage(save.error)}</FieldError>
            ) : null}
          </Field>
        </form>
      ) : (
        <div className="flex flex-wrap gap-2">
          {canStore ? (
            <Button
              variant="outline"
              aria-label={`${change} for ${service.title}`}
              onClick={() => setEditing(true)}
            >
              {change}
            </Button>
          ) : null}
          {stored ? (
            <Button
              variant="outline"
              aria-label={`Remove key for ${service.title}`}
              disabled={clear.isPending}
              onClick={() => clear.mutate({ path })}
            >
              Remove key
            </Button>
          ) : null}
        </div>
      )}
      {clear.isError ? (
        <p className="text-destructive">{errorMessage(clear.error)}</p>
      ) : null}
    </li>
  )
}
