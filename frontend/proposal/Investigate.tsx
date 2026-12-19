import { useState } from "react"
import {
  ArrowRight,
  Boxes,
  LocateFixed,
  Radar,
  ChevronRight,
  Check,
  Circle,
  X,
  FileImage,
  Globe,
  MapPin,
  AtSign,
  FileText,
  ShieldCheck,
  Pause,
  Play,
  Plus,
  CircleAlert,
} from "lucide-react"
import { media, sites, useCase } from "./case"
import { AI, Badge, Title, Cite, Dialog } from "./shared"
import "./case.css"

export function Review() {
  const {
    pending,
    retry,
    phase,
    go,
    read,
    confirmed,
    rejected,
    notes,
    toggleNotes,
  } = useCase()
  const tasks = [
    {
      icon: LocateFixed,
      title: "Verify the harbor location",
      detail: "One conflict on the leading candidate",
      view: "Locate",
      time: "10:28",
      show: confirmed === null && rejected.length < 3,
    },
    {
      icon: Boxes,
      title:
        phase === "Finding ready"
          ? "Check the account credit"
          : "Approve the attribution plan",
      detail:
        phase === "Finding ready"
          ? "One proposed account"
          : "Review the scope before the first run",
      view: "Agents",
      time: "10:26",
      show: ["Plan ready", "Finding ready"].includes(phase),
    },
    {
      icon: Radar,
      title: "Check a vessel entry",
      detail: "The Kestrel entered the harbor area",
      view: "Watch",
      time: "10:18",
      show: !read,
    },
  ] as const
  return (
    <>
      <Title
        actions={
          <button className="outline" onClick={() => toggleNotes(true)}>
            Case notes · {notes.length}
          </button>
        }
      >
        Port Verra
      </Title>
      <div className="workspace">
        <section className="scroll">
          <div className="brief">
            <img src={media[0].src} alt="" />
            <div>
              <small>Case brief</small>
              <h2>Where was the harbor image taken, and who published it?</h2>
              <button onClick={() => go("Evidence")}>
                Inspect evidence <ArrowRight />
              </button>
            </div>
          </div>
          <div className="panel inset">
            <div className="line">
              <h2>Needs review</h2>
              <Badge>{pending} open</Badge>
            </div>
            {tasks
              .filter((t) => t.show)
              .map((t) => (
                <button
                  className="task"
                  key={t.view}
                  onClick={() => go(t.view)}
                >
                  <span className="glyph">
                    <t.icon />
                  </span>
                  <span>
                    <strong>{t.title}</strong>
                    <small>{t.detail}</small>
                  </span>
                  <code>{t.time}</code>
                  <ChevronRight />
                </button>
              ))}
            {!pending && (
              <p>
                No pending decisions. Running jobs may still return findings.
              </p>
            )}
            {!retry && (
              <button className="task" onClick={() => go("Evidence")}>
                <CircleAlert className="warn" />
                Partial reverse search · 1 engine unavailable
                <ChevronRight />
              </button>
            )}
          </div>
        </section>
        <aside className="panel scroll inset">
          <h3>Investigations</h3>
          <button className="task" onClick={() => go("Locate")}>
            <span>
              <strong>Harbor approach</strong>
              <small>
                {confirmed !== null
                  ? "Confirmed"
                  : rejected.length === 3
                    ? "No candidates left"
                    : "Shortlist ready"}
              </small>
            </span>
            <ChevronRight />
          </button>
          <button className="task" onClick={() => go("Agents")}>
            <span>
              <strong>Attribution</strong>
              <small>{phase}</small>
            </span>
            <ChevronRight />
          </button>
          <h3>Recent evidence</h3>
          {[2, 1, 0].map((i) => (
            <div className="line" key={i}>
              <Cite id={i} />
              <code>{media[i].time}</code>
            </div>
          ))}
          <h3>Case record</h3>
          <p>
            {confirmed !== null
              ? sites[confirmed].name + " confirmed."
              : "Location unresolved."}{" "}
            {phase === "Accepted"
              ? "Reference credit checked."
              : "Attribution unresolved."}
          </p>
          <button className="outline" onClick={() => go("Report")}>
            Preview report <ArrowRight />
          </button>
        </aside>
      </div>
    </>
  )
}

export function Agents() {
  const {
    count,
    advancePlan,
    sent,
    send,
    goal,
    setGoal,
    steps,
    setSteps,
    phase,
    setPhase,
    account,
    setAccount,
    go,
  } = useCase()
  const [approval, ask] = useState(false)

  const [feedback, set] = useState("")

  const ready = phase === "Plan ready",
    running = phase === "Running",
    paused = phase === "Paused",
    finding = phase === "Finding ready"
  function progress() {
    if (count + 1 === steps.length) setPhase("Finding ready")
    advancePlan(count + 1)
    if (feedback.trim()) {
      send([...sent, feedback])
      set("")
    }
  }
  return (
    <>
      <Title
        actions={<Badge tone={running ? "success" : "waiting"}>{phase}</Badge>}
      >
        Attribution agent
      </Title>
      <div className="workspace">
        <section className="panel scroll">
          <div className="inset goal">
            <div className="line">
              <h3>Investigation goal</h3>
            </div>
            {ready ? (
              <input
                aria-label="Investigation goal"
                value={goal}
                onChange={(e) => setGoal(e.target.value)}
              />
            ) : (
              <h2>{goal}</h2>
            )}
            <div className="row">
              <Cite id={0} />
              <Cite id={3} />
            </div>
          </div>
          {finding || phase === "Accepted" || phase === "Rejected" ? (
            <div className="inset">
              <div className="line">
                <h2>Account credit</h2>
                {finding && <AI />}
              </div>
              <small>Local model · investigation v1 · Round {count}</small>
              <blockquote>“South Quay · image courtesy of @quaylog”</blockquote>
              <Cite id={3} />
              <p>
                The caption credits an account for the reference image. It does
                not establish who first published the subject.
              </p>
              {finding ? (
                <>
                  <label>
                    Proposed account
                    <input
                      value={account}
                      onChange={(e) => setAccount(e.target.value)}
                    />
                  </label>
                  <div className="row">
                    <button
                      className="outline"
                      onClick={() => setPhase("Rejected")}
                    >
                      Reject
                    </button>
                    <button
                      className="primary"
                      disabled={!account.trim()}
                      onClick={() => setPhase("Accepted")}
                    >
                      Accept into graph
                    </button>
                  </div>
                </>
              ) : (
                <button className="outline" onClick={() => go("Graph")}>
                  {phase} · Inspect graph <ArrowRight />
                </button>
              )}
            </div>
          ) : (
            <div className="inset">
              <div className="line">
                <h2>{ready ? "Review plan" : "Run trail"}</h2>
                <AI />
              </div>
              <small>
                Local model · investigation v1 · {steps.length} steps
              </small>
              {steps.map((step, i) => (
                <div className="plan row" key={i}>
                  <span className="number">
                    {i < count ? <Check /> : i + 1}
                  </span>
                  {ready ? (
                    <input
                      aria-label={"Step " + (i + 1)}
                      value={step}
                      onChange={(e) =>
                        setSteps(
                          steps.map((s, j) => (j === i ? e.target.value : s))
                        )
                      }
                    />
                  ) : (
                    <span>
                      {step}
                      <small>
                        {i < count
                          ? "Completed"
                          : count === i
                            ? phase
                            : "Queued"}
                      </small>
                    </span>
                  )}
                  {ready && (
                    <button
                      aria-label={"Remove step " + (i + 1)}
                      disabled={steps.length === 1}
                      onClick={() => setSteps(steps.filter((_, j) => j !== i))}
                    >
                      <X />
                    </button>
                  )}
                </div>
              ))}
              {ready && (
                <button
                  onClick={() => setSteps([...steps, ""])}
                  disabled={steps.length >= 5}
                >
                  <Plus />
                  Add step
                </button>
              )}
              {sent.map((text, i) => (
                <p key={i} className="notice">
                  Feedback · {text}
                </p>
              ))}
              {(running || paused) && (
                <textarea
                  aria-label="Feedback"
                  value={feedback}
                  onChange={(e) => set(e.target.value)}
                  placeholder="Steer the next round…"
                />
              )}
            </div>
          )}
        </section>
        <aside className="panel inspector">
          <div className="scroll inset">
            <h3>Run limits</h3>
            <p className="row good">
              <ShieldCheck />
              Local AI · Case evidence only
            </p>
            <small>This plan has no outside tool calls.</small>
            {["Rounds", "Tool calls", "Input tokens"].map((name, i) => (
              <div key={name}>
                <div className="line">
                  <strong>{name}</strong>
                  <code>
                    {[count, count * 2, count * 12000][i]} / {[5, 10, 80000][i]}
                  </code>
                </div>
                <progress value={count} max={i === 2 ? 6.667 : 5} />
              </div>
            ))}
            <h3>Approval scope</h3>
            <p>
              {ready
                ? "Nothing has run. Approve once to start the listed steps."
                : "Plan approved. The agent stays within the agreed steps and limits."}{" "}
              Each finding needs a separate decision before it enters the graph.
            </p>
            {paused && (
              <p className="notice">
                No new jobs will start. Active jobs can still finish.
              </p>
            )}
            {running && (
              <small>Use “Simulate round” to advance this sample run.</small>
            )}
          </div>
          {ready && (
            <div className="actions">
              <button
                className="primary"
                disabled={!goal.trim() || steps.some((s) => !s.trim())}
                onClick={() => ask(true)}
              >
                Review approval <ArrowRight />
              </button>
            </div>
          )}
          {(paused || running) && (
            <div className="actions">
              <button
                className="outline"
                onClick={() => setPhase(paused ? "Running" : "Paused")}
              >
                {paused ? (
                  <>
                    <Play />
                    Resume
                  </>
                ) : (
                  <>
                    <Pause />
                    Pause
                  </>
                )}
              </button>
              <button className="primary" disabled={paused} onClick={progress}>
                Simulate round
              </button>
            </div>
          )}
        </aside>
      </div>
      {approval && (
        <Dialog title="Approve this plan?" close={() => ask(false)}>
          <h3>{goal}</h3>
          <ol>
            {steps.map((step, i) => (
              <li key={i}>{step}</li>
            ))}
          </ol>
          <p>Only local evidence · 5 rounds · 10 calls · 80,000 input tokens</p>
          <button
            className="primary"
            onClick={() => {
              setPhase("Running")
              ask(false)
            }}
          >
            Approve and run
          </button>
        </Dialog>
      )}
    </>
  )
}

export function Graph() {
  const { confirmed, phase, account, go, openEvidence } = useCase()
  const nodes = [
    {
      title: "harbor_04.webp",
      Icon: FileImage,
      x: 20,
      y: 21,
      kind: "Subject",
      parent: 2,
      relation: "similar image",
      claim: "Uploaded for review",
      id: 0,
      to: "Locate",
      action: "Check location",
    },
    {
      title: "port.example",
      Icon: Globe,
      x: 23,
      y: 78,
      kind: "Domain",
      parent: 2,
      relation: "hosts",
      claim: "Source of the reference view",
      id: 1,
      to: "Agents",
      action: "Investigate attribution",
    },
    {
      title: "South Quay page",
      Icon: FileText,
      x: 50,
      y: 47,
      kind: "Page",
      parent: 2,
      relation: "",
      claim: "Caption credits a harbor photograph",
      id: 3,
      to: "Evidence",
      action: "Inspect evidence",
    },
    ...(confirmed !== null
      ? [
          {
            title: sites[confirmed].name,
            Icon: MapPin,
            x: 76,
            y: 16,
            kind: "Location",
            parent: 0,
            relation: "located at",
            claim: "Confirmed by investigator",
            id: 0,
            to: "Report",
            action: "Review bundle",
          },
        ]
      : []),
    ...(phase === "Accepted"
      ? [
          {
            title: account,
            Icon: AtSign,
            x: 77,
            y: 78,
            kind: "Account",
            parent: 2,
            relation: "credits",
            claim: "Credited on the captured page",
            id: 3,
            to: "Agents",
            action: "Review attribution",
          },
        ]
      : []),
  ]
  const [index, pick] = useState(1)
  const node = nodes[index]
  const [pivot, show] = useState(false)
  const [run, finish] = useState(false)
  return (
    <>
      <Title actions={<Badge>{nodes.length} entities</Badge>}>
        Entity graph
      </Title>
      <div className="workspace">
        <section className="graph panel">
          {nodes.map(({ x, y, title, Icon, kind }, i) => {
            const parent = nodes[nodes[i].parent]
            return (
              <div key={kind}>
                {i !== 2 && (
                  <>
                    <svg
                      viewBox="0 0 100 100"
                      preserveAspectRatio="none"
                      aria-hidden="true"
                    >
                      <line
                        x1={x}
                        y1={y}
                        x2={parent.x}
                        y2={parent.y}
                        stroke="currentColor"
                        vectorEffect="non-scaling-stroke"
                      />
                    </svg>
                    <small
                      style={{
                        left: (parent.x + x) / 2 + "%",
                        top: (parent.y + y) / 2 + "%",
                      }}
                    >
                      {nodes[i].relation}
                    </small>
                  </>
                )}
                <button
                  aria-pressed={index === i}
                  onClick={() => pick(i)}
                  style={{ left: x + "%", top: y + "%" }}
                >
                  <span>
                    <Icon />
                  </span>
                  <b>{title}</b>
                </button>
              </div>
            )
          })}
        </section>
        <aside className="panel inset scroll">
          <Badge>{node.kind}</Badge>
          <h2>{node.title}</h2>
          <h3>Statement</h3>
          <p>{node.claim}</p>
          <Cite id={node.id} />
          <small>
            {media[node.id].origin} · {media[node.id].time} UTC
          </small>
          {index === 1 && (
            <>
              <h3>Related page</h3>
              <button className="task" onClick={() => pick(2)}>
                <FileText />
                South Quay page
                <ChevronRight />
              </button>
            </>
          )}
          {node.kind === "Account" && (
            <blockquote>“South Quay · image courtesy of @quaylog”</blockquote>
          )}
          <h3>Follow this lead</h3>
          <button
            className="full outline"
            onClick={() => {
              if (node.to === "Evidence") openEvidence(node.id)
              else if (
                node.to === "Locate" ||
                node.to === "Report" ||
                node.to === "Agents"
              )
                go(node.to)
            }}
          >
            {node.action}
            <ArrowRight />
          </button>
          {index === 1 && (
            <>
              <button className="primary full" onClick={() => show(true)}>
                Domain pivot <ArrowRight />
              </button>
              <small>Recipe · 2 lookups · via VPN</small>
              {run && (
                <p className="notice">
                  Partial · Certificate lookup timed out. No DNS records in the
                  sample. Existing statements are unchanged.
                </p>
              )}
            </>
          )}
        </aside>
      </div>
      {pivot && (
        <Dialog title="Domain pivot" close={() => show(false)}>
          <p>
            DNS and certificate providers would receive port.example via VPN.
            This demonstration uses a fixed response.
          </p>
          <p className="row">
            <Circle />
            DNS records
          </p>
          <p className="row">
            <Circle />
            Certificate history
          </p>
          <button
            className="primary"
            onClick={() => {
              finish(true)
              show(false)
            }}
          >
            Simulate recipe
          </button>
        </Dialog>
      )}
    </>
  )
}
