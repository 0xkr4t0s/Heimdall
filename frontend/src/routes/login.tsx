import { createFileRoute } from "@tanstack/react-router"

import { LoginPage } from "@/features/auth/login-page"

type LoginSearch = { redirect?: string }

export const Route = createFileRoute("/login")({
  staticData: { title: "Sign in" },
  validateSearch: (search: Record<string, unknown>): LoginSearch => ({
    redirect:
      typeof search.redirect === "string" && search.redirect.startsWith("/")
        ? search.redirect
        : undefined,
  }),
  component: function LoginRoute() {
    const { redirect } = Route.useSearch()
    return <LoginPage redirectTo={redirect} />
  },
})
