import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listCasePlatesOptions,
  listCasePlatesQueryKey,
  listPlateServicesOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CasePlate, ClueView, PlateServices } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { countriesOf, countryName, either, servicesFor } from "./model"

const UNFINISHED = new Set(["queued", "running"])

const LINK = "text-accent-foreground underline underline-offset-2"

/**
 * INV-012, UI-015: the number plates this investigation read. For each it offers the lookup, or the key
 * to add when no service for the plate's country can be asked yet. Nothing is sent before a click.
 */
export function PlateSuggestions({
  caseId,
  investigationId,
  clues,
}: {
  caseId: string
  investigationId: string
  clues: ClueView[]
}) {
  // What the server makes of these clues changes with them, so they are part of the key.
  const read = clues
    .filter((c) => c.type === "licence_plate" && c.status !== "rejected")
    .map((c) => `${c.id} ${c.status}`)
    .join(",")
  const path = { case_id: caseId }
  const plates = useQuery({
    ...listCasePlatesOptions({ path }),
    queryKey: [...listCasePlatesQueryKey({ path }), read] as never,
    enabled: read !== "",
    refetchInterval: ({ state }) =>
      (state.data as CasePlate[] | undefined)?.some((p) =>
        p.lookups.some((l) => UNFINISHED.has(l.status))
      )
        ? 3000
        : false,
  })
  const services = useQuery({
    ...listPlateServicesOptions(),
    enabled: read !== "",
  })
  const here = (plates.data ?? []).filter((p) =>
    p.investigation_ids.includes(investigationId)
  )
  if (!read || !here.length || !services.data) return null
  return (
    <section
      aria-label="Number plates"
      className="flex max-h-[40%] shrink-0 flex-col gap-2 overflow-y-auto border-b bg-card p-3"
    >
      <h3 className="text-base font-semibold">
        {here.length === 1 ? "Number plate seen" : "Number plates seen"}
      </h3>
      <ul className="flex flex-col gap-2">
        {here.map((plate) => (
          <Plate
            key={plate.plate}
            caseId={caseId}
            plate={plate}
            services={services.data}
          />
        ))}
      </ul>
    </section>
  )
}

function Plate({
  caseId,
  plate,
  services,
}: {
  caseId: string
  plate: CasePlate
  services: PlateServices
}) {
  const queryClient = useQueryClient()
  const id = React.useId()
  const [chosen, setChosen] = React.useState("")
  const [region, setRegion] = React.useState("")
  const look = useMutation({
    ...createJobMutation(),
    onSuccess: () =>
      queryClient.invalidateQueries({
        queryKey: listCasePlatesQueryKey({ path: { case_id: caseId } }),
      }),
  })
  // One country is taken as read; of several, or none, the operator picks.
  const only = plate.countries.length === 1 ? plate.countries[0] : ""
  const country = only || chosen
  const choices = plate.countries.length
    ? plate.countries
    : countriesOf(services.services)
  const able = servicesFor(services.services, country)
  const ready = able.filter((s) => s.ready)
  const needsRegion = services.countries_with_states.includes(country)
  const made = plate.lookups.find((l) => !country || l.country === country)

  return (
    <li className="flex flex-wrap items-center gap-x-3 gap-y-1.5 text-sm">
      <span className="rounded-md border px-2 py-0.5 font-mono font-medium">
        {plate.plate}
      </span>
      {only ? <span>{countryName(only)}</span> : null}
      {!plate.complete ? (
        <span className="text-muted-foreground">
          Not every character could be read, so it can't be looked up.
        </span>
      ) : made ? (
        <Link
          to="/cases/$caseId/jobs/$jobId"
          params={{ caseId, jobId: made.job_id }}
          className={LINK}
        >
          {UNFINISHED.has(made.status) ? "Looking it up" : "Looked up"}
        </Link>
      ) : (
        <>
          {only ? null : (
            <>
              <label htmlFor={`${id}-country`} className="sr-only">
                Country of {plate.plate}
              </label>
              <select
                id={`${id}-country`}
                value={chosen}
                onChange={(event) => setChosen(event.target.value)}
                className="h-8 rounded-md border border-input bg-transparent px-2"
              >
                <option value="">Which country?</option>
                {choices.map((code) => (
                  <option key={code} value={code}>
                    {countryName(code)}
                  </option>
                ))}
              </select>
            </>
          )}
          {!country ? null : ready.length ? (
            <form
              className="flex flex-wrap items-center gap-2"
              onSubmit={(event) => {
                event.preventDefault()
                look.mutate({
                  path: { case_id: caseId },
                  body: {
                    adapters: ["inv_plate"],
                    input: {
                      plate: plate.plate,
                      country,
                      ...(needsRegion ? { state: region.trim() } : {}),
                    },
                  },
                })
              }}
            >
              {needsRegion ? (
                <Input
                  aria-label={`State or province of ${plate.plate}`}
                  placeholder="State, such as CA"
                  value={region}
                  onChange={(event) => setRegion(event.target.value)}
                  className="h-8 w-40"
                />
              ) : null}
              <Button
                type="submit"
                size="sm"
                disabled={look.isPending || (needsRegion && !region.trim())}
              >
                Look it up
              </Button>
              <span className="text-muted-foreground">
                Sends the plate to {either(ready.map((s) => s.title))}.
              </span>
            </form>
          ) : able.length ? (
            <span>
              Add a key for {either(able.map((s) => s.title))} to look it up.{" "}
              <Link to="/settings" hash="number-plates" className={LINK}>
                Add a key in Settings
              </Link>
            </span>
          ) : (
            <span className="text-muted-foreground">
              No lookup service knows the plates of {countryName(country)}.
            </span>
          )}
        </>
      )}
      {look.data && plate.complete && !made ? (
        <Link
          to="/cases/$caseId/jobs/$jobId"
          params={{ caseId, jobId: look.data.job_id }}
          className={LINK}
        >
          The lookup failed. See why
        </Link>
      ) : null}
      {look.isError ? (
        <span role="alert" className="text-destructive">
          {errorMessage(look.error)}
        </span>
      ) : null}
    </li>
  )
}
