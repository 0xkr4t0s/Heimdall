import { createFileRoute } from "@tanstack/react-router"

import { NewSearchPage } from "@/features/search/new-search-page"
import { shaList } from "@/features/search/model"

type SearchSearch = { images?: string[] }

// MV-001/006: start a reverse search from images or a video.
export const Route = createFileRoute("/_app/cases/$caseId/reverse-search")({
  staticData: { title: "Reverse search" },
  validateSearch: (search: Record<string, unknown>): SearchSearch => {
    const images = shaList(search.images)
    return images.length ? { images } : {}
  },
  component: function ReverseSearch() {
    const { caseId } = Route.useParams()
    const { images = [] } = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <NewSearchPage
        caseId={caseId}
        images={images}
        onImagesChange={(next) =>
          void navigate({
            search: next.length ? { images: next } : {},
            replace: true,
          })
        }
      />
    )
  },
})
