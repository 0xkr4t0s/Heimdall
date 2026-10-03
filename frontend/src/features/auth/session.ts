import type { QueryClient } from "@tanstack/react-query"
import { redirect } from "@tanstack/react-router"

import { isUnauthorized } from "@/api/errors"
import { meOptions } from "@/api/gen/@tanstack/react-query.gen"

/** For beforeLoad on signed-in routes: loads the session or sends you to /login, then back. */
export async function requireSession(
  queryClient: QueryClient,
  returnTo: string
) {
  try {
    return await queryClient.ensureQueryData({
      ...meOptions(),
      staleTime: 60_000,
    })
  } catch (error) {
    if (isUnauthorized(error)) {
      throw redirect({ to: "/login", search: { redirect: returnTo } })
    }
    throw error
  }
}
