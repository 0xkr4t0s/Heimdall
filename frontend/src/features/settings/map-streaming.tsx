import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  getMapConfigQueryKey,
  getMapStreamingOptions,
  getMapStreamingQueryKey,
  setMapStreamingMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { MapStreaming } from "@/api/gen/types.gen"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"

function stateText({ on, state, detail }: MapStreaming): string {
  if (!on)
    return state === "ready"
      ? "Maps show only what is already on your server."
      : "No map is installed. Your server can fetch one with: heimdall map fetch-basemap"
  if (state === "installing") return "The world map is being installed."
  if (state === "failed")
    return `The world map couldn't be installed yet: ${detail ?? "no reason given"}. Heimdall tries again by itself.`
  return "The world map is installed."
}

/** GEO-003, docs/13 §8.2: load map areas as they are looked at, or only show what was downloaded. */
export function MapStreamingSection() {
  const queryClient = useQueryClient()
  const streaming = useQuery({
    ...getMapStreamingOptions(),
    refetchInterval: (query) =>
      query.state.data?.on && query.state.data.state !== "ready" ? 5000 : false,
  })
  const save = useMutation({
    ...setMapStreamingMutation(),
    onSuccess: (next) => {
      queryClient.setQueryData(getMapStreamingQueryKey(), next)
      void queryClient.invalidateQueries({ queryKey: getMapConfigQueryKey() })
    },
  })
  return (
    <section
      aria-labelledby="maps"
      className="mt-6 flex flex-col gap-4 rounded-xl border bg-card p-6"
    >
      <h2 id="maps" className="text-lg font-semibold">
        Maps
      </h2>
      {streaming.data ? (
        <>
          <Field orientation="horizontal">
            <Switch
              id="map-streaming"
              checked={streaming.data.on}
              disabled={save.isPending}
              onCheckedChange={(on) => save.mutate({ body: { on } })}
            />
            <FieldContent>
              <FieldLabel htmlFor="map-streaming">
                Load maps as I look around
              </FieldLabel>
              <FieldDescription>
                Your server asks for a whole area at a time, together with three
                decoy areas nearby, so the map provider can't tell which one you
                are looking at. Areas you have seen are kept. Turn this off to
                show only maps you have downloaded.
              </FieldDescription>
            </FieldContent>
          </Field>
          <p className="text-muted-foreground">{stateText(streaming.data)}</p>
          {save.isError ? (
            <FieldError>{errorMessage(save.error)}</FieldError>
          ) : null}
        </>
      ) : streaming.isError ? (
        <p className="text-destructive">Couldn't load the map settings.</p>
      ) : (
        <Skeleton className="h-16" />
      )}
    </section>
  )
}
