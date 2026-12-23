import { MutationCache, QueryCache, QueryClient } from "@tanstack/react-query"
import { createRouter } from "@tanstack/react-router"

import { isUnauthorized } from "@/api/errors"
import { getInboxQueryKey } from "@/api/gen/@tanstack/react-query.gen"
import { ScreenError } from "@/components/screen-error"
import { scrollKeyOf } from "@/features/evidence/open-evidence"
import { routeTree } from "./routeTree.gen"

export type RouterContext = { queryClient: QueryClient }

export function createAppRouter(
  queryClient: QueryClient,
  options: Partial<Parameters<typeof createRouter>[0]> = {}
) {
  return createRouter({
    routeTree,
    context: { queryClient },
    defaultPreload: "intent",
    defaultErrorComponent: ScreenError,
    scrollRestoration: true,
    getScrollRestorationKey: scrollKeyOf,
    ...options,
  })
}

export type AppRouter = ReturnType<typeof createAppRouter>

/** Query client whose 401s (an expired session) send the operator back to sign in. */
export function createAppQueryClient(
  getRouter: () => AppRouter | undefined
): QueryClient {
  const onError = (error: unknown) => {
    const router = getRouter()
    if (!isUnauthorized(error) || !router) return
    if (router.state.location.pathname === "/login") return
    queryClient.clear()
    void router.navigate({
      to: "/login",
      search: { redirect: router.state.location.href },
    })
  }
  const queryClient: QueryClient = new QueryClient({
    queryCache: new QueryCache({ onError }),
    mutationCache: new MutationCache({
      onError,
      // Almost anything the operator does can answer something that waits (UI-007).
      onSuccess: () =>
        void queryClient.invalidateQueries({ queryKey: getInboxQueryKey() }),
    }),
    defaultOptions: {
      queries: {
        staleTime: 10_000,
        retry: (count, error) => !isUnauthorized(error) && count < 2,
      },
    },
  })
  return queryClient
}

declare module "@tanstack/react-router" {
  interface Register {
    router: AppRouter
  }
}
