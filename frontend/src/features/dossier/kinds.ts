import {
  ClockIcon,
  FileImageIcon,
  MapIcon,
  PilcrowIcon,
  TableIcon,
  UserIcon,
  WaypointsIcon,
  type LucideIcon,
} from "lucide-react"

import type { Kind, LiveKind } from "./model"

export const KIND_ICON: Record<Kind, LucideIcon> = {
  text: PilcrowIcon,
  entity: UserIcon,
  set: TableIcon,
  chain: WaypointsIcon,
  map: MapIcon,
  evidence: FileImageIcon,
  timeline: ClockIcon,
}

/** As the menus offer them. */
export const LIVE_KINDS: LiveKind[] = [
  "entity",
  "set",
  "chain",
  "map",
  "evidence",
  "timeline",
]
