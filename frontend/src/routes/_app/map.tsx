import { createFileRoute } from "@tanstack/react-router"

import { MapPage } from "@/features/map/map-page"

// MG.4 (GEO-003 part): the map with the local basemap and imagery sources.
export const Route = createFileRoute("/_app/map")({
  staticData: { title: "Map" },
  component: MapPage,
})
