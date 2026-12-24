import { useQuery } from "@tanstack/react-query"

import { getMapConfigOptions } from "@/api/gen/@tanstack/react-query.gen"

/** What the map can show. Asked again while the world map installs itself, so maps fill in by themselves. */
export function useMapConfig() {
  return useQuery({
    ...getMapConfigOptions(),
    refetchInterval: (query) => {
      const stream = query.state.data?.stream
      return stream && stream.state !== "ready" ? 5000 : false
    },
  })
}
