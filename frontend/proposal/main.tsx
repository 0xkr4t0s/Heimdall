import { useState, useEffect } from "react"
import { createRoot } from "react-dom/client"
import {
  ShieldCheck,
  Search,
  ChevronRight,
  Folder,
  Moon,
  Sun,
  NotebookPen,
  FlaskConical,
  ArrowUpRight,
} from "lucide-react"
import {
  Study,
  useStudy,
  useCase,
  pages,
  screens,
  media,
  type Screen,
} from "./case"
import { Dialog } from "./shared"
import { Locate } from "./Locate"
import { Review, Agents, Graph } from "./Investigate"
import { Evidence, Timeline, Watch, Report } from "./Record"
import "@fontsource-variable/instrument-sans/wdth.css"
import "@fontsource-variable/jetbrains-mono"
import "./style.css"

const views = {
  Review,
  Evidence,
  Locate,
  Agents,
  Graph,
  Timeline,
  Watch,
  Report,
}
function Commands({ close }: { close: () => void }) {
  const { go, openEvidence } = useCase()
  const [query, set] = useState("")
  const options = [
    ...pages.map((page) => ({ name: page, action: () => go(page) })),
    ...media.map((m, i) => ({ name: m.name, action: () => openEvidence(i) })),
    { name: "Review agent plan or findings", action: () => go("Agents") },
    { name: "Check harbor location", action: () => go("Locate") },
  ].filter((o) => o.name.toLowerCase().includes(query.trim().toLowerCase()))
  return (
    <Dialog title="Search Port Verra" close={close}>
      <input
        type="search"
        autoFocus
        aria-label="Search case"
        placeholder="Find a file, view or action…"
        value={query}
        onChange={(e) => set(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && options.length) {
            options[0].action()
            close()
          }
        }}
      />
      {options.map((o) => (
        <button
          className="line full"
          key={o.name}
          onClick={() => {
            o.action()
            close()
          }}
        >
          {o.name}
          <ArrowUpRight />
        </button>
      ))}
      {!options.length && <p>No matches in this case.</p>}
    </Dialog>
  )
}
function Notes() {
  const { notes, annotate, toggleNotes } = useCase()
  const [value, set] = useState("")
  return (
    <Dialog title="Case notes" close={() => toggleNotes(false)}>
      {notes.map((n, i) => (
        <p className="notice" key={i}>
          {n}
        </p>
      ))}
      <textarea
        autoFocus
        aria-label="New case note"
        placeholder="What needs checking?"
        value={value}
        onChange={(e) => set(e.target.value)}
      />
      <button
        className="primary"
        disabled={!value.trim()}
        onClick={() => {
          annotate([...notes, value])
          set("")
        }}
      >
        Add note
      </button>
      <small>Prototype notes disappear on reload.</small>
    </Dialog>
  )
}
function Shell() {
  const { page, go, showNotes, toggleNotes, pending } = useCase()
  const [dark, theme] = useState(false)
  const [search, open] = useState(false)
  useEffect(() => {
    function keys(e: KeyboardEvent) {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault()
        if (!document.querySelector("dialog[open]")) open(true)
      }
    }
    window.addEventListener("keydown", keys)
    return () => window.removeEventListener("keydown", keys)
  }, [])
  const View = views[page]
  const navigate = (p: Screen) => {
    go(p)
    document.querySelector("main")?.scrollTo(0, 0)
  }
  return (
    <div className={"app" + (dark ? " dark" : "")}>
      <nav aria-label="Case views">
        <svg
          className="mark"
          viewBox="0 0 40 40"
          fill="none"
          aria-hidden="true"
        >
          <path
            stroke="white"
            strokeWidth="4.5"
            d="M6 32V8l14 8 14-8v24M12 36v-9l8-5 8 5v9"
          />
          <path d="m20 2 6 4-6 4-6-4z" fill="#ff773e" />
        </svg>
        {pages.map((p) => {
          const Icon = screens[p]
          return (
            <button
              key={p}
              aria-label={p}
              aria-current={page === p ? "page" : undefined}
              onClick={() => navigate(p)}
            >
              <Icon />
              {p}
              {p === "Review" && pending > 0 && <b>{pending}</b>}
            </button>
          )
        })}
        <button className="notes" onClick={() => toggleNotes(true)}>
          <NotebookPen />
          Notes
        </button>
      </nav>
      <header>
        <strong className="brand">Heimdall</strong>
        <i />
        <button className="case" onClick={() => navigate("Review")}>
          <Folder />
          Port Verra
        </button>
        <ChevronRight />
        <strong>{page}</strong>
        <span className="spacer" />
        <button className="search" onClick={() => open(true)}>
          <Search />
          Search case<kbd>Ctrl K</kbd>
        </button>
        <span className="row policy">
          <ShieldCheck />
          Local AI
        </span>
        <i />
        <button aria-label="Switch theme" onClick={() => theme(!dark)}>
          {dark ? <Sun /> : <Moon />}
        </button>
      </header>
      <main key={page}>
        <View />
      </main>
      <footer>
        <FlaskConical />
        Synthetic case · Prototype
        <span className="spacer" />
        14 Jun 2026 <i /> UTC
      </footer>
      {search && <Commands close={() => open(false)} />}
      {showNotes && <Notes />}
    </div>
  )
}
function App() {
  return (
    <Study.Provider value={useStudy()}>
      <Shell />
    </Study.Provider>
  )
}
createRoot(document.getElementById("root")!).render(<App />)
