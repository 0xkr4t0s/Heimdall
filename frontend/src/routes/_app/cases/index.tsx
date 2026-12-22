import { createFileRoute } from "@tanstack/react-router"

import { CaseListPage } from "@/features/cases/case-list-page"

export const Route = createFileRoute("/_app/cases/")({
  staticData: { title: "Cases" },
  component: CaseListPage,
})
