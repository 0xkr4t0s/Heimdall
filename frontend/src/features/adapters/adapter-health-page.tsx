import { PageHeader } from "@/components/page-header"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"

// CORE-012. Rows come from the adapter registry API (M0.6); see the canvas for the target layout.
export function AdapterHealthPage() {
  return (
    <>
      <PageHeader
        title="Adapter health"
        actions={
          <Button variant="outline" disabled>
            Run all canaries
          </Button>
        }
      />
      <div className="w-full max-w-[1360px] px-6 py-7 md:px-10">
        <Empty className="border bg-card">
          <EmptyHeader>
            <EmptyTitle>No adapters registered</EmptyTitle>
            <EmptyDescription>
              Each source and tool shows here with its route, last success, last
              failure and daily canary result.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      </div>
    </>
  )
}
