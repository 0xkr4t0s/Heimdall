import { createFileRoute } from "@tanstack/react-router"

import { PageHeader } from "@/components/page-header"
import { QuestionsPage } from "@/features/ask/questions-page"

// AI-015: questions of every case.
export const Route = createFileRoute("/_app/ask")({
  staticData: { title: "Questions" },
  component: function Ask() {
    return (
      <>
        <PageHeader
          title="Questions"
          description="Ask in your own words. The answer comes with its sources and every search behind it."
        />
        <div className="w-full px-6 py-7 md:px-10">
          <QuestionsPage />
        </div>
      </>
    )
  },
})
