import { FolderPlusIcon } from "lucide-react"

import { PageHeader } from "@/components/page-header"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"

// CORE-001. The table, filters and actions are built against the cases API in M0.8/M0.9.
export function CaseListPage() {
  return (
    <>
      <PageHeader title="Cases" actions={<Button disabled>New case</Button>} />
      <div className="w-full max-w-[1360px] px-6 py-7 md:px-10">
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <FolderPlusIcon />
            </EmptyMedia>
            <EmptyTitle>No cases yet</EmptyTitle>
            <EmptyDescription>
              A case holds the evidence, entities, jobs and notes for one
              investigation. Create one to start.
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button disabled>New case</Button>
          </EmptyContent>
        </Empty>
      </div>
    </>
  )
}
