import { createFileRoute, Outlet } from "@tanstack/react-router"

import { AppShell } from "@/components/app-shell"

// Signed-in layout. The session check (redirect to /login) is added with auth in M0.7.
export const Route = createFileRoute("/_app")({
  component: () => (
    <AppShell>
      <Outlet />
    </AppShell>
  ),
})
