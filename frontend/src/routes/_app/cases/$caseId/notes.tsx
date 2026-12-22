import { createFileRoute } from "@tanstack/react-router"

import { NotesPage } from "@/features/notes/notes-page"

export const Route = createFileRoute("/_app/cases/$caseId/notes")({
  staticData: { title: "Notes" },
  component: function Section() {
    const { caseId } = Route.useParams()
    return <NotesPage caseId={caseId} />
  },
})
