import { createFileRoute } from "@tanstack/react-router"

import { CodePage } from "@/features/code/code-page"

/** The failed run that "Fix this tool" was pressed on. */
type CodeSearch = { job?: string; run?: string }

export const Route = createFileRoute("/_app/code")({
  staticData: { title: "Code" },
  validateSearch: (search: Record<string, unknown>): CodeSearch =>
    typeof search.job === "string" && typeof search.run === "string"
      ? { job: search.job, run: search.run }
      : {},
  component: function Code() {
    const { job, run } = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <CodePage
        fix={job && run ? { jobId: job, runId: run } : null}
        onFixDone={() => void navigate({ search: {}, replace: true })}
      />
    )
  },
})
