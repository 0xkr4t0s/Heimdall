import { createFileRoute, Outlet } from "@tanstack/react-router"

import { AppShell } from "@/components/app-shell"
import { requireSession } from "@/features/auth/session"
import { noteActivity } from "@/features/inbox/visit"

export const Route = createFileRoute("/_app")({
  beforeLoad: async ({ context, location }) => {
    const me = await requireSession(context.queryClient, location.href)
    // Before the first read of what waits, which asks from the end of the last visit.
    noteActivity()
    return { me }
  },
  component: () => (
    <AppShell>
      <Outlet />
    </AppShell>
  ),
})
