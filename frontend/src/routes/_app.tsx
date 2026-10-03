import { createFileRoute, Outlet } from "@tanstack/react-router"

import { AppShell } from "@/components/app-shell"
import { requireSession } from "@/features/auth/session"

export const Route = createFileRoute("/_app")({
  beforeLoad: async ({ context, location }) => {
    const me = await requireSession(context.queryClient, location.href)
    return { me }
  },
  component: () => (
    <AppShell>
      <Outlet />
    </AppShell>
  ),
})
