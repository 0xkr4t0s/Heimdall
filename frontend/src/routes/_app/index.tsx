import { createFileRoute } from "@tanstack/react-router"

import { InboxPage } from "@/features/inbox/inbox-page"

type InboxSearch = { item?: string }

// UI-007: the first screen after sign-in. `item` is the one that is open, so that Back returns to it.
export const Route = createFileRoute("/_app/")({
  staticData: { title: "Waiting for you" },
  validateSearch: (search: Record<string, unknown>): InboxSearch =>
    typeof search.item === "string" && search.item ? { item: search.item } : {},
  component: function Inbox() {
    const { item } = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <InboxPage
        openId={item}
        onOpen={(id) =>
          void navigate({
            search: { item: id },
            replace: true,
            resetScroll: false,
          })
        }
      />
    )
  },
})
