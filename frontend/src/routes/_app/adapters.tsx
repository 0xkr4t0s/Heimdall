import { createFileRoute } from "@tanstack/react-router"

import { AdapterHealthPage } from "@/features/adapters/adapter-health-page"

export const Route = createFileRoute("/_app/adapters")({
  staticData: { title: "Adapter health" },
  component: AdapterHealthPage,
})
