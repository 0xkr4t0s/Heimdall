import { useState, useRef, useEffect, type ReactNode } from "react"
import {
  Copy,
  FileText,
  X,
  Check,
  Sparkles,
  ArrowUpRight,
  ArrowRight,
} from "lucide-react"
import { capture, media, useCase } from "./case"

export function Dialog({
  title,
  close,
  children,
  wide = false,
}: {
  title: string
  close: () => void
  children: ReactNode
  wide?: boolean
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const dialog = ref.current!
    dialog.showModal()
    return () => dialog.close()
  }, [])
  return (
    <dialog
      ref={ref}
      aria-label={title}
      onCancel={close}
      className={wide ? "wide" : ""}
    >
      <div className="line">
        <h2>{title}</h2>
        <button aria-label="Close" onClick={close}>
          <X />
        </button>
      </div>
      {children}
    </dialog>
  )
}
export function Badge({
  children,
  tone = "",
}: {
  children: ReactNode
  tone?: string
}) {
  return <span className={"badge " + tone}>{children}</span>
}
export function AI() {
  return (
    <Badge tone="ai">
      <Sparkles /> AI draft
    </Badge>
  )
}
export function Cite({ id }: { id: number }) {
  const { openEvidence } = useCase()
  const [peek, show] = useState(false)
  const item = media[id]
  return (
    <>
      <button className="cite" onClick={() => show(true)}>
        {id === 3 ? <FileText /> : <img src={item.src} alt="" />}
        {item.name}
        <ArrowUpRight />
      </button>
      {peek && (
        <Dialog title={item.name} close={() => show(false)}>
          {id === 3 ? (
            <pre>{capture}</pre>
          ) : (
            <img alt={item.name} src={item.src} />
          )}
          <p>
            {item.origin} · {item.source}
          </p>
          <small>14 Jun 2026 · {item.time} UTC · SHA-256</small>
          <Hash id={id} />
          <button
            className="outline"
            onClick={() => {
              show(false)
              openEvidence(id)
            }}
          >
            Open in Evidence <ArrowRight />
          </button>
        </Dialog>
      )}
    </>
  )
}
export function Title({
  children,
  actions,
}: {
  children: ReactNode
  actions?: ReactNode
}) {
  return (
    <div className="title line">
      <div className="row">
        <h1>{children}</h1>
      </div>
      <div className="row">{actions}</div>
    </div>
  )
}
export function Hash({ id }: { id: number }) {
  const [copied, set] = useState(false)
  return (
    <div className="hash">
      <code>{media[id].hash}</code>
      <button
        aria-label="Copy SHA-256"
        onClick={async () => {
          await navigator.clipboard.writeText(media[id].hash)
          set(true)
          setTimeout(() => set(false), 1800)
        }}
      >
        {copied ? <Check /> : <Copy />}
      </button>
    </div>
  )
}
export function ToReport() {
  const { go } = useCase()
  return (
    <button className="primary" onClick={() => go("Report")}>
      View report <ArrowRight />
    </button>
  )
}
