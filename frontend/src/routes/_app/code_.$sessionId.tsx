import { createFileRoute } from "@tanstack/react-router"

import { ChangesPage } from "@/features/code/changes-page"

/** AI-016, card K3: what a coding session changed. */
export const Route = createFileRoute("/_app/code_/$sessionId")({
  staticData: { title: "Review changes" },
  component: function Changes() {
    const { sessionId } = Route.useParams()
    return <ChangesPage key={sessionId} session={sessionId} />
  },
})
