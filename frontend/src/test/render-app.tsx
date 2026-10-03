import { QueryClientProvider } from "@tanstack/react-query"
import { createMemoryHistory, RouterProvider } from "@tanstack/react-router"
import { render } from "@testing-library/react"

import { ThemeProvider } from "@/components/theme-provider"
import { Toaster } from "@/components/ui/sonner"
import { TooltipProvider } from "@/components/ui/tooltip"
import { createAppQueryClient, createAppRouter, type AppRouter } from "@/router"

// Renders the whole app at a URL, as main.tsx does. The API is mocked by MSW (src/test/msw.ts).
export async function renderApp(url: string) {
  const ref: { current?: AppRouter } = {}
  const queryClient = createAppQueryClient(() => ref.current)
  queryClient.setDefaultOptions({
    queries: { ...queryClient.getDefaultOptions().queries, retry: false },
  })
  const router = createAppRouter(queryClient, {
    history: createMemoryHistory({ initialEntries: [url] }),
  })
  ref.current = router
  const result = render(
    <ThemeProvider>
      <QueryClientProvider client={queryClient}>
        <TooltipProvider>
          <RouterProvider router={router} />
          <Toaster />
        </TooltipProvider>
      </QueryClientProvider>
    </ThemeProvider>
  )
  await router.load()
  return { ...result, router, queryClient }
}
