import { useState } from "react"
import {
  ArrowRight,
  Check,
  LocateFixed,
  Search,
  FileText,
  ChevronRight,
  Ship,
  Radar,
  Clock,
  Download,
  MapPin,
  TriangleAlert,
  ScanSearch,
  Plus,
} from "lucide-react"
import { capture, media, sites, useCase } from "./case"
import { Badge, Cite, Hash, Title, Dialog } from "./shared"
import { MapCanvas } from "./Locate"

export function Evidence() {
  const { source, openEvidence, go, retry, run } = useCase()
  const item = media[source]
  const [query, set] = useState("")
  const [search, show] = useState(false)
  const [collect, start] = useState(false)
  const [captured, save] = useState(false)

  const rows = media
    .map((m, id) => ({ ...m, id }))
    .filter((m) =>
      (m.name + " " + m.source + " " + m.hash).includes(
        query.trim().toLowerCase()
      )
    )
  return (
    <>
      <Title
        actions={
          <>
            <button className="outline" onClick={() => show(true)}>
              <ScanSearch />
              Reverse search · {retry ? "Complete" : "Partial"}
            </button>
            <button className="primary" onClick={() => start(true)}>
              <Plus />
              Capture page
            </button>
          </>
        }
      >
        Evidence
      </Title>
      <div className="workspace">
        <section className="panel scroll">
          <div className="line inset">
            <div className="row">
              <Search />
              <input
                aria-label="Filter evidence"
                placeholder="Filename, source or hash"
                type="search"
                value={query}
                onChange={(e) => set(e.target.value)}
              />
            </div>
            <small>{rows.length} items</small>
          </div>
          <div className="table">
            <div className="file labels">
              <span>File</span>
              <span>Origin</span>
              <span>Captured · UTC</span>
              <span>SHA-256</span>
            </div>
            {rows.map(({ name, id, origin, time, hash, src }) => (
              <button
                key={id}
                className="file"
                aria-pressed={id === source}
                onClick={() => openEvidence(id)}
              >
                <span className="row">
                  {src ? (
                    <img src={src} alt="" />
                  ) : (
                    <span className="glyph">
                      <FileText />
                    </span>
                  )}
                  {name}
                </span>
                <span>{origin}</span>
                <code>{time}</code>
                <code>
                  {hash.slice(0, 7)}…{hash.slice(-5)}
                </code>
              </button>
            ))}
            {!rows.length && (
              <p className="inset">
                No matches. Clear the filter to see all evidence.
              </p>
            )}
          </div>
        </section>
        <aside key={source} className="panel scroll inset">
          <h2>{item.name}</h2>
          {source === 3 ? (
            <pre>{capture}</pre>
          ) : (
            <img className="preview" src={item.src} alt={item.name} />
          )}
          <dl>
            <dt>Captured</dt>
            <dd>14 Jun · {item.time} UTC</dd>
            <dt>Source</dt>
            <dd>{item.source}</dd>
            <dt>Collected by</dt>
            <dd>
              {
                [
                  "Investigator",
                  "Page capture v1",
                  "Map export v1",
                  "Page capture v1",
                ][source]
              }
            </dd>
            {source !== 0 && (
              <>
                <dt>Run</dt>
                <dd>
                  <code>{source === 2 ? "R-062" : "R-057"}</code>
                </dd>
              </>
            )}
          </dl>
          <h3>SHA-256</h3>
          <Hash id={source} />
          {[1, 3].includes(source) && (
            <>
              <h3>Same capture</h3>
              <Cite id={source === 3 ? 1 : 3} />
            </>
          )}
          {source === 0 ? (
            <button className="primary full" onClick={() => go("Locate")}>
              <LocateFixed />
              Review location
            </button>
          ) : (
            <button
              className="full outline"
              onClick={() => go(source === 2 ? "Locate" : "Graph")}
            >
              {source === 2 ? "View shortlist" : "Open graph"}
              <ArrowRight />
            </button>
          )}
          <button className="full outline" onClick={() => go("Timeline")}>
            View time claims <Clock />
          </button>
        </aside>
      </div>
      {collect && (
        <Dialog title="Capture a page" close={() => start(false)}>
          <label>
            Sample address
            <input readOnly value="https://port.example/quay" />
          </label>
          <p>
            The capture browser would visit this page via VPN. The site can
            observe the visit. Public archiving is off.
          </p>
          {captured ? (
            <>
              <p className="notice">
                Same content as run R-057. The original stays intact.
              </p>
              <button
                className="outline"
                onClick={() => {
                  openEvidence(3)
                  start(false)
                }}
              >
                Inspect saved text
              </button>
            </>
          ) : (
            <button className="primary" onClick={() => save(true)}>
              Simulate capture
            </button>
          )}
          <small>Fixed example. No external requests.</small>
        </Dialog>
      )}
      {search && (
        <Dialog title="Reverse image search" close={() => show(false)}>
          <Cite id={0} />
          <p>Job 041 · 10:20 UTC · VPN</p>
          <div className="line">
            Lens <Badge tone="success">Succeeded</Badge>
          </div>
          <div className="line">
            Yandex{" "}
            {retry ? (
              <Badge tone="success">Succeeded</Badge>
            ) : (
              <Badge tone="waiting">Timeout</Badge>
            )}
          </div>
          {!retry && (
            <button className="outline" onClick={() => run(true)}>
              Simulate retry of failed run
            </button>
          )}
          <h3>1 merged result</h3>
          <div className="line">
            <Cite id={1} />
            <strong>Score {retry ? 5 : 3}</strong>
          </div>
          <p>Port Verra · Daily bulletin</p>
          <small>
            2 × {retry ? "2 engines" : "1 engine"} + 1 frame · No exact match.
            Ranking does not establish authorship.
          </small>
          <Cite id={3} />
        </Dialog>
      )}
    </>
  )
}

const events = [
  {
    time: "08:10",
    title: "Bulletin publication",
    text: "Time printed on the captured page. The publisher can edit it.",
    level: "Publisher claim",
    id: 3,
  },
  {
    time: "10:16",
    title: "Harbor image imported",
    text: "The subject existed by this time. There is no camera time in the file.",
    level: "Capture record",
    id: 0,
  },
  {
    time: "10:23",
    title: "Reference captured",
    text: "The page and its attachment were saved together in run R-057.",
    level: "Capture record",
    id: 1,
  },
  {
    time: "10:24",
    title: "Port map saved",
    text: "The map may predate the capture. Survey date unknown.",
    level: "Capture record",
    id: 2,
  },
]
export function Timeline() {
  const { source } = useCase()
  const [event, pick] = useState(events.find((e) => e.id === source)!)
  return (
    <>
      <Title actions={<Badge>14 Jun 2026 · UTC</Badge>}>
        Incident timeline
      </Title>
      <div className="workspace">
        <section className="panel scroll inset">
          <div className="line">
            <h2>Harbor approach</h2>
            <Badge tone="waiting">Camera time unknown</Badge>
          </div>
          <p>
            The first capture gives an upper bound. The publication time applies
            to the reference page.
          </p>
          <div className="timebar">
            {["08:00", "09:00", "10:00", "11:00"].map((t) => (
              <code key={t}>{t}</code>
            ))}
            {events.map((e, i) => (
              <button
                key={i}
                aria-label={e.title}
                aria-pressed={event === e}
                onClick={() => pick(e)}
                style={{
                  left:
                    ((Number(e.time.slice(0, 2)) - 8) * 60 +
                      Number(e.time.slice(-2))) /
                      1.8 +
                    "%",
                  top: 40 + i * 34,
                }}
              >
                {e.title}
              </button>
            ))}
          </div>
          {events.map((e) => (
            <button
              key={e.id}
              className="task"
              aria-pressed={e === event}
              onClick={() => pick(e)}
            >
              <code>{e.time}</code>
              <strong>{e.title}</strong>
              <Badge>{e.level}</Badge>
              <ChevronRight />
            </button>
          ))}
        </section>
        <aside className="panel inset scroll">
          <Badge>{event.level}</Badge>
          <h2>{event.title}</h2>
          {event.id === 3 ? (
            <pre>{capture}</pre>
          ) : (
            <img
              className="preview"
              src={media[event.id].src}
              alt={event.title}
            />
          )}
          <p>{event.text}</p>
          <Cite id={event.id} />
          <Hash id={event.id} />
        </aside>
      </div>
    </>
  )
}

export function Watch() {
  const { read, markRead, minute, setMinute, paused, pause } = useCase()

  const time = "10:" + String(minute).padStart(2, "0")
  const inside = minute >= 18 && minute <= 29
  return (
    <>
      <Title
        actions={
          <button className="outline" onClick={() => pause(!paused)}>
            <Radar />
            {paused ? "Resume monitor" : "Pause monitor"}
          </button>
        }
      >
        Harbor watch
      </Title>
      <div className="workspace">
        <section className="panel replay">
          <MapCanvas>
            <svg
              className="track"
              viewBox="0 0 100 100"
              preserveAspectRatio="none"
              aria-label="Kestrel track"
            >
              <rect
                x="32"
                y="59"
                width="22"
                height="35"
                strokeDasharray="5 4"
                fill="#d55e1f18"
                stroke="#a13d0f"
                vectorEffect="non-scaling-stroke"
              />
              <path
                d="M90 95 L30 70"
                stroke="#ffffff"
                strokeWidth="5"
                vectorEffect="non-scaling-stroke"
              />
              <path
                d="M90 95 L30 70"
                stroke="#23587b"
                strokeWidth="3"
                vectorEffect="non-scaling-stroke"
              />
            </svg>
            <span
              className="ship"
              style={{
                left: 90 - minute * 2 + "%",
                top: 95 - (minute * 25) / 30 + "%",
              }}
            >
              <Ship />
              Kestrel
            </span>
          </MapCanvas>
          <div className="inset">
            <div className="line">
              <strong>Replay · 14 Jun</strong>
              <code>{time} UTC</code>
              <Badge tone={inside ? "waiting" : ""}>
                {inside ? "Inside area" : "Outside area"}
              </Badge>
            </div>
            <input
              type="range"
              aria-label="Replay minute"
              min="0"
              max="30"
              value={minute}
              onChange={(e) => setMinute(Number(e.target.value))}
            />
            <div className="line">
              <code>10:00</code>
              <code>10:30</code>
            </div>
          </div>
        </section>
        <aside className="panel scroll inset">
          <div className="line">
            <h3>South Quay perimeter</h3>
            <Badge tone={paused ? "" : "success"}>
              {paused ? "Paused" : "Monitoring"}
            </Badge>
          </div>
          <p>
            Notify on vessel entry. Keep past tracks available during a pause.
          </p>
          <button className="task" onClick={() => setMinute(18)}>
            <span className="glyph">
              <Ship />
            </span>
            <span>
              <strong>Kestrel entered</strong>
              <small>10:18 UTC · {read ? "Reviewed" : "New alert"}</small>
            </span>
            <ChevronRight />
          </button>
          <dl>
            <dt>Source</dt>
            <dd>AIS · sample track</dd>
            <dt>At {time}</dt>
            <dd>{inside ? "Inside" : "Outside"}</dd>
            <dt>Last sample</dt>
            <dd>10:30 UTC</dd>
          </dl>
          <p className="notice">
            A track near the quay does not identify the ship in the image.
          </p>
          <button className="primary full" onClick={() => markRead(!read)}>
            <Check />
            {read ? "Mark unread" : "Mark reviewed"}
          </button>
        </aside>
      </div>
    </>
  )
}

export function Report() {
  const { phase, account, confirmed, go, trail, notes, include, check, round } =
    useCase()

  const [preview, open] = useState(false)
  return (
    <>
      <Title
        actions={
          <button className="primary" onClick={() => open(true)}>
            <Download />
            Preview handoff
          </button>
        }
      >
        Report
      </Title>
      <div className="workspace">
        <article className="panel scroll paper">
          <small>Verification report · 14 Jun 2026 · Synthetic case</small>
          <h2>Port Verra</h2>
          <p>
            {confirmed === null
              ? "The harbor location is unresolved."
              : "The investigator identified " +
                sites[confirmed].name +
                " in the harbor image."}{" "}
            The time of capture by the camera remains unknown.
          </p>
          <div className="comparison">
            {[0, 1].map((i) => (
              <div key={i}>
                <img src={media[i].src} alt={media[i].name} />
                <Cite id={i} />
              </div>
            ))}
          </div>
          {confirmed !== null && (
            <>
              <h3>Location</h3>
              <p>
                {sites[confirmed].position} · {trail.at(-1)}
              </p>
              <p className="row">
                <TriangleAlert className="warn" />
                Unresolved conflict ·{" "}
                {sites[confirmed].checks
                  .filter((_, i) => !sites[confirmed].supports[i])
                  .join(", ")}
              </p>
              <Cite id={2} />
            </>
          )}
          {phase === "Accepted" && (
            <>
              <h3>Attribution</h3>
              <p>
                The investigator recorded {account} as the credit for the
                reference image. Account ownership remains unverified.
              </p>
              <Cite id={3} />
            </>
          )}
          {include &&
            notes.map((n, i) => <p key={i}>Investigator note · {n}</p>)}
        </article>
        <aside className="panel scroll inset">
          <h3>Included records</h3>
          <button className="task" onClick={() => go("Locate")}>
            <MapPin />
            Location bundle
            <Badge>{confirmed === null ? "Excluded" : "Included"}</Badge>
            <ChevronRight />
          </button>
          <button className="task" onClick={() => go("Agents")}>
            <FileText />
            Account credit
            <Badge>{phase === "Accepted" ? "Included" : "Excluded"}</Badge>
            <ChevronRight />
          </button>
          <label>
            <input
              type="checkbox"
              checked={include}
              disabled={!notes.length}
              onChange={() => check(!include)}
            />{" "}
            Include case notes ({notes.length})
          </label>
          <p className="notice">
            Open leads and rejected proposals stay out of the narrative. The
            verification trail retains contrary evidence.
          </p>
          <h3>Evidence manifest</h3>
          {media.map((m, i) =>
            i < 2 || (i === 2 ? confirmed !== null : phase === "Accepted") ? (
              <div key={i} className="line">
                <Cite id={i} />
                <code>{m.hash.slice(0, 8)}</code>
              </div>
            ) : null
          )}
        </aside>
      </div>
      {preview && (
        <Dialog title="Handoff preview" close={() => open(false)}>
          <p>Self-contained HTML · Print to PDF · Evidence ZIP</p>
          <p>
            Check the ZIP against its SHA-256 manifest offline. A match verifies
            the bytes. Readers still need to check each claim.
          </p>
          {confirmed !== null && (
            <>
              <h3>Location trail</h3>
              <p>{round} rounds · 3 candidates · Pier shape challenged</p>
              {trail.map((e, i) => (
                <p key={i}>{e}</p>
              ))}
            </>
          )}
          <small>Prototype only. No files are exported.</small>
        </Dialog>
      )}
    </>
  )
}
