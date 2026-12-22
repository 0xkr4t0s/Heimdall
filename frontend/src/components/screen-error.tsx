import { useQueryClient } from "@tanstack/react-query"
import { useRouter, type ErrorComponentProps } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"

/**
 * Stands in for a screen that failed to draw (UI-009). The router puts it in place of the innermost
 * route that failed, so the rail, and a case's tabs, stay.
 */
export function ScreenError({ error, reset }: ErrorComponentProps) {
  const router = useRouter()
  const queryClient = useQueryClient()
  const retry = () => {
    // What this screen had read may be what broke it, so it is read afresh.
    queryClient.removeQueries({ type: "inactive" })
    reset()
    void router.invalidate()
  }
  return (
    <div className="px-6 py-10 md:px-10">
      <Empty role="alert" className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>This screen couldn't be shown</EmptyTitle>
          <EmptyDescription>
            An error stopped it from being drawn. Try again, or open another
            screen.
          </EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button onClick={retry}>Try again</Button>
          <p className="font-mono text-xs break-words text-muted-foreground">
            {errorMessage(error)}
          </p>
        </EmptyContent>
      </Empty>
    </div>
  )
}
