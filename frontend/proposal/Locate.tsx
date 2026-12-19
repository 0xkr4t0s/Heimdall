import { useState, type ReactNode } from "react"
import {
  ArrowUpRight,
  ChevronRight,
  Check,
  X,
  MapPin,
  Plus,
  Minus,
  Maximize,
  Scan,
  Image,
  Layers,
  CircleCheck,
  TriangleAlert,
  Sparkles,
  History,
  Send,
  ShieldCheck,
  ChevronDown,
  GitCompareArrows,
} from "lucide-react"
import { useCase, sites, clues, media } from "./case"
import { Dialog, Title, Badge, Cite, AI, ToReport } from "./shared"
import "./locate.css"

export function MapCanvas({ children }: { children?: ReactNode }) {
  const [zoom, set] = useState(1)
  return (
    <div className="map">
      <div className="atlas" style={{ transform: "scale(" + zoom + ")" }}>
        <img alt="Illustrative street map of Port Verra" src={media[2].src} />
        <b style={{ left: "49%", top: "21%" }}>Port Verra</b>
        <b style={{ left: "20%", top: "40%" }}>West Terminal</b>
        <b style={{ left: "73%", top: "30%" }}>San Luca</b>
        <b style={{ left: "84%", top: "68%" }}>Punta Verde</b>
        <em>Verra Bay</em>
        {children}
      </div>
      <div className="zoom">
        <button
          aria-label="Zoom in"
          disabled={zoom >= 1.25}
          onClick={() => set(1.25)}
        >
          <Plus />
        </button>
        <button
          aria-label="Zoom out"
          disabled={zoom === 1}
          onClick={() => set(1)}
        >
          <Minus />
        </button>
      </div>
      <span className="scale">{zoom === 1 ? 500 : 400} m</span>
    </div>
  )
}
function MapReview() {
  const { site, pick, rejected, openEvidence, setTab } = useCase()
  return (
    <div className="canvas">
      <MapCanvas>
        {sites.map((s, i) => (
          <button
            key={s.name}
            aria-label={"Map · " + s.name}
            aria-pressed={site === i}
            className={"pin" + (rejected.includes(i) ? " ruled" : "")}
            style={{ left: s.x + "%", top: s.y + "%" }}
            onClick={() => {
              pick(i)
              setTab("Candidates")
            }}
          >
            <span>{i + 1}</span>
            {site === i && (
              <>
                <i style={{ width: s.radius * 0.0375 + "cqw" }} />
                <strong>{s.name}</strong>
              </>
            )}
          </button>
        ))}
      </MapCanvas>
      <button className="map-source" onClick={() => openEvidence(2)}>
        <Layers />
        Port map
        <ArrowUpRight />
      </button>
    </div>
  )
}
function Photo({
  select,
  selected,
}: {
  select: (id: number) => void
  selected: number
}) {
  const { decisions, openEvidence } = useCase()
  const [boxes, show] = useState(true)
  const [full, expand] = useState(false)
  return (
    <div className="photo canvas">
      <div className="frame">
        <img
          alt="Two orange dock cranes, a cargo ship and a striped lighthouse"
          src={media[0].src}
        />
        {boxes &&
          clues.map(({ box: [x, y, w, h], title }, i) => (
            <button
              key={title}
              aria-label={"Inspect " + title}
              aria-pressed={i === selected}
              className={"box " + decisions[i]}
              style={{
                left: x + "%",
                top: y + "%",
                width: w + "%",
                height: h + "%",
              }}
              onClick={() => select(i)}
            >
              <b>{String.fromCharCode(65 + i)}</b>
            </button>
          ))}
      </div>
      <div className="tools">
        <button
          title="Show clue boxes"
          aria-label="Show clue boxes"
          aria-pressed={boxes}
          onClick={() => show(!boxes)}
        >
          <Scan />
          Clues
        </button>
        <button aria-label="View full frame" onClick={() => expand(true)}>
          <Maximize />
        </button>
      </div>
      <button className="filename" onClick={() => openEvidence(0)}>
        <Image />
        {media[0].name}
        <ArrowUpRight />
      </button>
      {full && (
        <Dialog
          wide
          title="Full frame · harbor_04.webp"
          close={() => expand(false)}
        >
          <img src={media[0].src} alt="Original harbor view without overlays" />
        </Dialog>
      )}
    </div>
  )
}
function Crop({ id }: { id: number }) {
  return (
    <span
      className="crop"
      style={{
        backgroundImage: "url(" + media[0].src + ")",
        backgroundPosition: clues[id].crop,
      }}
    />
  )
}
function Candidates({ select }: { select: (id: number) => void }) {
  const {
    site,
    pick,
    confirmed,
    confirm,
    rejected,
    reject,
    record,
    decisions,
  } = useCase()
  const s = sites[site]
  const [action, set] = useState("")
  const locked = confirmed !== null
  const conflict = clues.filter((_, i) => !s.supports[i])
  const [accuracy, edit] = useState("")
  function finish() {
    if (action === "Confirm") {
      confirm(site)
      record("Confirmed " + s.name + " within " + (accuracy || s.radius) + " m")
    } else {
      reject([...rejected, site])
      record("Rejected " + s.name)
      const next = sites.findIndex(
        (_, i) => i !== site && !rejected.includes(i)
      )
      if (next >= 0) pick(next)
    }
    set("")
  }
  return (
    <>
      <div className="scroll">
        <div className="ranks">
          {sites.map((candidate, i) => (
            <button
              key={candidate.name}
              className="rank"
              aria-pressed={site === i}
              onClick={() => pick(i)}
            >
              <span className="number">{i + 1}</span>
              <span>
                <strong>{candidate.name}</strong>
                <code>{candidate.position}</code>
              </span>
              <small>
                {rejected.includes(i)
                  ? "Rejected"
                  : confirmed === i
                    ? "Confirmed"
                    : "± " + candidate.radius + " m"}
              </small>
            </button>
          ))}
        </div>
        <div className="checks">
          <div className="line">
            <h3>Evidence check</h3>
            <AI />
          </div>
          {clues.map((clue, i) => (
            <button className="check" key={i} onClick={() => select(i)}>
              <Crop id={i} />
              <span>
                <strong>{clue.title}</strong>
                <small>
                  {decisions[i] === "Rejected" ? "Rejected clue" : s.checks[i]}
                </small>
              </span>
              {decisions[i] === "Rejected" ? (
                <X aria-label="Rejected" />
              ) : s.supports[i] ? (
                <CircleCheck className="good" aria-label="Supports" />
              ) : (
                <TriangleAlert className="warn" aria-label="Conflicts" />
              )}
            </button>
          ))}
          <button className="full outline" onClick={() => set("Compare")}>
            <GitCompareArrows />
            Compare with reference
          </button>
          <small className="model">Local vision · geo-round v1 · Round 4</small>
        </div>
      </div>
      <div className="actions">
        {locked ? (
          <>
            <span className="good row">
              <Check />
              {sites[confirmed].name}
            </span>
            <ToReport />
          </>
        ) : rejected.includes(site) ? (
          <p>Rejected. The decision remains in the trail.</p>
        ) : (
          <>
            <button className="outline" onClick={() => set("Reject")}>
              <X />
              Reject
            </button>
            <button className="primary" onClick={() => set("Confirm")}>
              <MapPin />
              Confirm location
            </button>
          </>
        )}
      </div>
      {action && (
        <Dialog
          wide={action !== "Reject"}
          title={
            action === "Compare" ? "Compare views" : action + " " + s.name + "?"
          }
          close={() => set("")}
        >
          {action !== "Reject" && (
            <div className="comparison">
              {[0, site === 0 ? 1 : 2].map((id) => (
                <section key={id}>
                  <img src={media[id].src} alt={media[id].name} />
                  <Cite id={id} />
                </section>
              ))}
            </div>
          )}
          {action === "Reject" ? (
            <p>
              Keep the rejected candidate and its sources in the investigation
              trail.
            </p>
          ) : (
            <>
              <p>
                {site === 0
                  ? "Reference shows South Quay."
                  : "Only the port map covers " +
                    s.name +
                    ". No matching street view is available."}
              </p>
              {conflict.map((c) => (
                <p className="notice" key={c.title}>
                  Conflict · {s.checks[clues.indexOf(c)]}
                </p>
              ))}
            </>
          )}
          {action === "Confirm" && (
            <>
              <label>
                Accuracy in metres
                <input
                  type="number"
                  min="1"
                  placeholder={String(s.radius)}
                  value={accuracy}
                  onChange={(e) => edit(e.target.value)}
                />
              </label>
              <p>
                This adds a location to the sample graph and report. The
                proposed bundle includes the subject, reference, comparison and
                decision trail.
              </p>
            </>
          )}
          {action !== "Compare" && (
            <button
              className="primary"
              disabled={
                action === "Confirm" && !!accuracy && Number(accuracy) < 1
              }
              onClick={finish}
            >
              {action === "Confirm"
                ? "Confirm and add to report"
                : "Reject candidate"}
            </button>
          )}
        </Dialog>
      )}
    </>
  )
}
function Clues({
  selected,
  select,
}: {
  selected: number
  select: (i: number) => void
}) {
  const { decisions, decide, record, confirmed } = useCase()
  const clue = clues[selected]
  function change(value: string) {
    decide(decisions.map((d, i) => (i === selected ? value : d)))
    record(value + " · " + clue.title)
  }
  return (
    <div className="scroll inset">
      {clues.map((c, i) => (
        <button
          key={i}
          className="check"
          aria-pressed={i === selected}
          onClick={() => select(i)}
        >
          <Crop id={i} />
          <span>
            <strong>{c.title}</strong>
            <small>{decisions[i]}</small>
          </span>
          <ChevronRight />
        </button>
      ))}
      <h3>{clue.title}</h3>
      <AI />
      <p>{clue.observation}</p>
      <small>Local vision · geo-round v1 · Round 2</small>
      <p>Reference</p>
      <Cite id={clue.ref} />
      {confirmed === null && (
        <div className="row">
          <button
            className="outline"
            disabled={decisions[selected] === "Rejected"}
            onClick={() => change("Rejected")}
          >
            Reject clue
          </button>
          <button
            className="primary"
            disabled={decisions[selected] === "Accepted"}
            onClick={() => change("Accepted")}
          >
            Accept clue
          </button>
        </div>
      )}
    </div>
  )
}
function Trail() {
  const {
    trail,
    record,
    mode,
    setMode,
    outside,
    allow,
    round,
    advance,
    confirmed,
  } = useCase()
  const [prompt, ask] = useState(false)
  const [note, write] = useState("")
  return (
    <div className="scroll inset">
      <div className="line">
        <h3>Geolocation agent</h3>
        <select
          aria-label="Run mode"
          disabled={confirmed !== null}
          value={mode}
          onChange={(e) => {
            setMode(e.target.value)
            record(e.target.value + " selected")
          }}
        >
          <option>Autopilot</option>
          <option>Step</option>
        </select>
      </div>
      <small>Local vision · geo-round v1</small>
      <p>Round {round} / 8 · 9 / 30 calls · 82k / 400k tokens</p>
      <progress value={round} max="8" />
      <button
        className="full outline"
        disabled={confirmed !== null}
        onClick={() =>
          outside
            ? (allow(false), record("Withdrew outside access"))
            : ask(true)
        }
      >
        <ShieldCheck />
        {outside ? "Withdraw outside access" : "Review outside access"}
      </button>
      {prompt && (
        <Dialog title="Allow outside tools?" close={() => ask(false)}>
          <p>
            Reverse image search would send the harbor image to a search
            provider through the VPN to find earlier copies.
          </p>
          <Cite id={0} />
          <p>
            Approval covers all outside tools for this investigation, including
            future rounds. Withdrawing cancels active outside jobs and restores
            the prompt. Data already sent cannot be recalled.
          </p>
          <button
            className="primary"
            onClick={() => {
              allow(true)
              record("Allowed outside tools")
              ask(false)
            }}
          >
            Allow for this investigation
          </button>
          <small>Simulation only. No data leaves this page.</small>
        </Dialog>
      )}
      <ol className="trail">
        {[
          "Subject opened · harbor_04.webp",
          "Three clues proposed",
          "Two references compared",
          "Challenge flagged the pier shape",
          ...trail,
        ].map((event, i) => (
          <li key={i}>
            <strong>{i < 4 ? "Round " + (i + 1) : "Update"}</strong>
            {event}
            {i === 2 && <Cite id={1} />}
          </li>
        ))}
      </ol>
      {confirmed === null && (
        <>
          <textarea
            aria-label="Steer next round"
            placeholder="Steer the next round…"
            value={note}
            onChange={(e) => write(e.target.value)}
          />
          <div className="row">
            <button
              className="outline"
              disabled={!note.trim()}
              onClick={() => {
                record("Feedback · " + note)
                write("")
              }}
            >
              <Send />
              Add note
            </button>
            <button
              className="primary"
              disabled={round >= 8 || !!note.trim()}
              onClick={() => {
                advance(round + 1)
                record("Round " + (round + 1) + " · No new matches")
              }}
            >
              {round >= 8 ? "Budget used" : "Next round"}
            </button>
          </div>
        </>
      )}
    </div>
  )
}
export function Locate() {
  const { tab, setTab, round, confirmed, rejected } = useCase()
  const [selected, select] = useState(0)
  function focus(i: number) {
    select(i)
    setTab("Clues")
  }
  return (
    <>
      <Title
        actions={
          <button className="run" onClick={() => setTab("Trail")}>
            <Sparkles />
            Geolocation agent
            <i />
            Round {round} of 8 <ChevronDown />
          </button>
        }
      >
        Harbor approach{" "}
        <Badge tone={confirmed === null ? "waiting" : "success"}>
          {confirmed !== null
            ? "Confirmed"
            : rejected.length === 3
              ? "No candidates left"
              : "Needs review"}
        </Badge>
      </Title>
      <div className="workspace">
        <section className="visuals">
          <Photo select={focus} selected={tab === "Clues" ? selected : -1} />
          <MapReview />
        </section>
        <aside className="panel inspector">
          <div className="tabs">
            {["Candidates", "Clues", "Trail"].map((t, i) => (
              <button
                key={t}
                aria-pressed={tab === t}
                onClick={() => setTab(t)}
              >
                {i === 2 && <History />}
                {t}
                {i < 2 && <span>3</span>}
              </button>
            ))}
          </div>
          {tab === "Candidates" ? (
            <Candidates select={focus} />
          ) : tab === "Clues" ? (
            <Clues selected={selected} select={focus} />
          ) : (
            <Trail />
          )}
        </aside>
      </div>
    </>
  )
}
