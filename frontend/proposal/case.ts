import { createContext, useContext, useState } from "react"
import {
  Boxes,
  Inbox,
  Images,
  LocateFixed,
  Workflow,
  ChartGantt,
  Radar,
  BookOpenText,
} from "lucide-react"
import harbor from "./harbor.webp"
import reference from "./reference.webp"
import chart from "./chart.webp"

export const screens = {
  Review: Inbox,
  Evidence: Images,
  Locate: LocateFixed,
  Agents: Boxes,
  Graph: Workflow,
  Timeline: ChartGantt,
  Watch: Radar,
  Report: BookOpenText,
}
export type Screen = keyof typeof screens
export const pages = Object.keys(screens) as Screen[]
import capture from "./capture.txt?raw"
export { capture }
export const media = [
  {
    name: "harbor_04.webp",
    src: harbor,
    hash: "9bf7f94b155bea3c0b63013e303f3ac0d0cb4dce7c6578121c4842bebdd09bb3",
    origin: "File upload",
    source: "Investigator",
    time: "10:16:02",
  },
  {
    name: "south_quay.webp",
    src: reference,
    hash: "a6bb65b8823abd92a97809def8ba29c874e85e4e0a70e253a2eb0460eb8391ce",
    origin: "Page capture",
    source: "port.example/quay",
    time: "10:23:51",
  },
  {
    name: "port_verra.webp",
    src: chart,
    hash: "7b26e9c36bb7467f70caf638019cc8f8b4e625941f2778fd041c2a032d0ddb87",
    origin: "Map extract",
    source: "atlas.example/verra",
    time: "10:24:09",
  },
  {
    name: "capture.txt",
    src: "",
    hash: "4a0f1337c8a7966667a32d09f9110b6f117fad9d8f6ac56e427ff5b70375bea0",
    origin: "Page text",
    source: "port.example/quay",
    time: "10:23:51",
  },
]
export const clues = [
  {
    title: "Striped lighthouse",
    box: [83, 39, 10, 26],
    crop: "94% 52%",
    observation: "One red band on a white tower.",
    ref: 1,
  },
  {
    title: "Twin dock cranes",
    box: [4, 23, 29, 43],
    crop: "8% 43%",
    observation: "Two orange cranes west of the light.",
    ref: 1,
  },
  {
    title: "Breakwater shape",
    box: [57, 60, 25, 12],
    crop: "75% 69%",
    observation: "A bend near the base of the tower.",
    ref: 2,
  },
]
export const sites = [
  {
    name: "South Quay",
    position: "42.3142° N, 16.8250° E",
    radius: 120,
    x: 50,
    y: 65,
    checks: [
      "Same red band and lantern deck",
      "Both visible in the quay capture",
      "Port map shows a straight pier",
    ],
    supports: [true, true, false],
  },
  {
    name: "West Terminal",
    position: "42.3149° N, 16.8110° E",
    radius: 180,
    x: 30.6,
    y: 62,
    checks: [
      "No beacon on the terminal plan",
      "Two berths marked for cranes",
      "Elbow at the end of the pier",
    ],
    supports: [false, true, true],
  },
  {
    name: "Punta Verde",
    position: "42.3151° N, 16.8498° E",
    radius: 250,
    x: 85,
    y: 54,
    checks: [
      "Beacon marked on the cape",
      "No commercial berth nearby",
      "Rocky shore without a pier",
    ],
    supports: [true, false, false],
  },
]
export const plan = [
  "Read the captured page for an account credit",
  "Compare the credit with the upload record",
  "Check for a conflicting attribution",
]
export function useStudy() {
  const [count, advancePlan] = useState(0)
  const [sent, send] = useState<string[]>([])
  const [retry, run] = useState(false)
  const [paused, pause] = useState(false)
  const [minute, setMinute] = useState(18)
  const [include, check] = useState(false)
  const [page, go] = useState<Screen>("Locate")
  const [site, pick] = useState(0)
  const [source, inspect] = useState(0)
  const [confirmed, confirm] = useState<number | null>(null)
  const [rejected, reject] = useState<number[]>([])
  const [decisions, decide] = useState(["Accepted", "Proposed", "Proposed"])
  const [goal, setGoal] = useState("Who published the harbor image?")
  const [phase, setPhase] = useState("Plan ready")
  const [steps, setSteps] = useState(plan)
  const [account, setAccount] = useState("@quaylog")
  const [read, markRead] = useState(false)
  const [notes, annotate] = useState<string[]>([])
  const [showNotes, toggleNotes] = useState(false)
  const [outside, allow] = useState(false)
  const [trail, log] = useState<string[]>([])
  const [mode, setMode] = useState("Autopilot")
  const [round, advance] = useState(4)
  const [tab, setTab] = useState("Candidates")
  function openEvidence(id: number) {
    inspect(id)
    go("Evidence")
  }
  function record(entry: string) {
    log((prev) => [...prev, entry])
  }
  const pending =
    Number(confirmed === null && rejected.length < sites.length) +
    Number(["Plan ready", "Finding ready"].includes(phase)) +
    Number(!read)
  return {
    count,
    advancePlan,
    sent,
    send,
    retry,
    run,
    paused,
    pause,
    minute,
    setMinute,
    include,
    check,
    page,
    go,
    site,
    pick,
    source,
    openEvidence,
    confirmed,
    confirm,
    rejected,
    reject,
    decisions,
    decide,
    goal,
    setGoal,
    phase,
    setPhase,
    steps,
    setSteps,
    account,
    setAccount,
    read,
    markRead,
    notes,
    annotate,
    showNotes,
    toggleNotes,
    outside,
    allow,
    trail,
    record,
    mode,
    setMode,
    round,
    advance,
    tab,
    setTab,
    pending,
  }
}
export const Study = createContext<ReturnType<typeof useStudy> | null>(null)
export function useCase() {
  return useContext(Study)!
}
