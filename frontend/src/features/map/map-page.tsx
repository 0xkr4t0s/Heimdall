import * as React from "react"
import type { MapConfig } from "@/api/gen/types.gen"
import { PageHeader } from "@/components/page-header"
import { Segmented } from "@/components/segmented"
import { Skeleton } from "@/components/ui/skeleton"
import { readPreference, writePreference } from "@/lib/preferences"
import { MapView } from "./map-view"
import { layerOptions } from "./style"
import { useMapConfig } from "./use-map-config"

// The Map page (MG.4): the basemap and imagery sources, until the case Map tab (MG.8) and the
// geolocation workspace put things on it.

const LAYER_PREF = "map.layer"

function description(cfg: MapConfig): string | undefined {
  if (cfg.stream) return "Loads as you look around, with decoy areas"
  const bm = cfg.basemap
  if (!bm) return undefined
  const detail = bm.detail_bbox
    ? `, street level to z${bm.max_zoom} in the fetched area`
    : ""
  return `Local basemap ${bm.build ?? ""}${detail}`.trim()
}

export function MapPage() {
  const config = useMapConfig()
  const [layer, setLayer] = React.useState(
    () => readPreference(LAYER_PREF) ?? "basemap"
  )

  if (config.isPending) {
    return (
      <div className="flex h-full flex-col gap-4 p-6">
        <Skeleton className="h-8 w-40" />
        <Skeleton className="flex-1" />
      </div>
    )
  }
  if (config.isError) {
    return (
      <div className="p-6 text-base text-destructive">
        Couldn't load the map settings.
      </div>
    )
  }
  const cfg = config.data
  const imagery = cfg.imagery.find((s) => s.name === layer)?.name ?? null
  const options = layerOptions(cfg)
  const installing = !cfg.basemap && cfg.stream
  const choose = (value: string) => {
    setLayer(value)
    writePreference(LAYER_PREF, value)
  }

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title="Map"
        description={description(cfg)}
        actions={
          options.length > 1 ? (
            <Segmented
              label="Map layer"
              value={imagery ?? "basemap"}
              options={options}
              onChange={choose}
            />
          ) : null
        }
      />
      {installing ? (
        <div
          role="status"
          className="m-6 rounded-lg border border-dashed p-8 text-base text-muted-foreground md:mx-10"
        >
          <p className="font-medium text-foreground">
            {installing.state === "failed"
              ? "The world map couldn't be installed yet"
              : "Installing the world map"}
          </p>
          <p className="mt-2">
            {installing.state === "failed"
              ? `${installing.detail ?? "No reason given."} Heimdall tries again by itself.`
              : "This happens once and takes a minute or two. The map opens here when it is ready."}
          </p>
        </div>
      ) : cfg.basemap || cfg.imagery.length ? (
        <div className="min-h-[24rem] flex-1">
          <MapView
            config={cfg}
            imagery={cfg.basemap ? imagery : (imagery ?? cfg.imagery[0].name)}
          />
        </div>
      ) : (
        <div className="m-6 rounded-lg border border-dashed p-8 text-base text-muted-foreground md:mx-10">
          <p className="font-medium text-foreground">No basemap yet</p>
          <p className="mt-2">
            Fetch it once on the server; it is then served locally and works
            offline:
          </p>
          <pre className="mt-3 rounded-md bg-muted p-3 font-mono text-xs text-foreground">
            heimdall map fetch-basemap --bbox west,south,east,north
          </pre>
          <p className="mt-3">
            Or turn on "Load maps as I look around" in Settings.
          </p>
        </div>
      )}
    </div>
  )
}
