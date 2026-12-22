import * as React from "react"
import type { ITheme } from "@xterm/xterm"
import "@xterm/xterm/css/xterm.css"

import { errorMessage } from "@/api/errors"
import { openCodeTerminal } from "@/api/gen/sdk.gen"
import { Button } from "@/components/ui/button"
import { observeTheme, token } from "@/lib/theme-tokens"
import { bytesOf, copied, parts, webAddress } from "./model"

type Connection = "connecting" | "connected" | "disconnected" | "error"

function colours(): ITheme {
  const foreground = token("--foreground", "rgb(20, 20, 20)")
  return {
    background: token("--card", "rgb(255, 255, 255)"),
    foreground,
    cursor: foreground,
    selectionBackground: token("--accent", "rgb(200, 210, 240)"),
  }
}

/**
 * Claude Code's own terminal (AI-016). What it shows comes from the container, so nothing it asks for
 * happens by itself: a copy or a link is offered to the operator, who sees all of it first.
 */
export function CodeTerminal({ ended }: { ended: boolean }) {
  const screen = React.useRef<HTMLDivElement>(null)
  const [attempt, setAttempt] = React.useState(0)
  const [connection, setConnection] = React.useState<Connection>("connecting")
  const [problem, setProblem] = React.useState<string | null>(null)
  const [offer, setOffer] = React.useState<string | null>(null)

  React.useEffect(() => {
    let cancelled = false
    const cleanUp: (() => void)[] = []
    async function connect() {
      try {
        const [{ Terminal }, { FitAddon }] = await Promise.all([
          import("@xterm/xterm"),
          import("@xterm/addon-fit"),
        ])
        // A fresh one-time link per attempt: tokens work once and expire after a minute.
        const { data } = await openCodeTerminal({ throwOnError: true })
        if (cancelled || !screen.current) return

        // Until the past is written nothing goes back: it holds questions of the program, which the
        // terminal would answer a second time.
        let live = false
        const terminal = new Terminal({
          cursorBlink: true,
          fontFamily: getComputedStyle(screen.current).fontFamily,
          fontSize: 13,
          minimumContrastRatio: 4.5,
          scrollback: 5000,
          theme: colours(),
          linkHandler: { activate: (_event, uri) => setOffer(uri) },
        })
        cleanUp.push(() => terminal.dispose())
        const fit = new FitAddon()
        terminal.loadAddon(fit)
        terminal.open(screen.current)
        fit.fit()

        const url = new URL(data.ws_path, window.location.href)
        url.protocol = url.protocol === "https:" ? "wss:" : "ws:"
        const socket = new WebSocket(url)
        socket.binaryType = "arraybuffer"
        cleanUp.push(() => socket.close())
        const send = (typed: Uint8Array<ArrayBuffer>) => {
          if (live && socket.readyState === WebSocket.OPEN)
            for (const part of parts(typed)) socket.send(part)
        }
        const sendSize = () => {
          if (live && socket.readyState === WebSocket.OPEN)
            socket.send(
              JSON.stringify({ cols: terminal.cols, rows: terminal.rows })
            )
        }
        terminal.onData((typed) => send(new TextEncoder().encode(typed)))
        terminal.onBinary((typed) => send(bytesOf(typed)))
        terminal.onResize(sendSize)
        terminal.parser.registerOscHandler(52, (data) => {
          const text = copied(data)
          if (live && text) setOffer(text)
          return true
        })
        socket.onmessage = ({ data }: MessageEvent<ArrayBuffer | string>) => {
          if (typeof data !== "string") {
            terminal.write(new Uint8Array(data))
            return
          }
          // The past ends here.
          terminal.write("", () => {
            live = true
            sendSize()
            terminal.focus()
            if (!cancelled) setConnection("connected")
          })
        }
        socket.onclose = () => {
          live = false
          if (!cancelled) setConnection("disconnected")
        }

        const resized = new ResizeObserver(() => fit.fit())
        resized.observe(screen.current)
        cleanUp.push(() => resized.disconnect())
        cleanUp.push(
          observeTheme(() => {
            terminal.options.theme = colours()
          })
        )
      } catch (e) {
        if (cancelled) return
        setProblem(errorMessage(e))
        setConnection("error")
      }
    }
    void connect()
    return () => {
      cancelled = true
      for (const undo of cleanUp.reverse()) undo()
    }
  }, [attempt])

  const reconnect = () => {
    setProblem(null)
    setConnection("connecting")
    setAttempt((n) => n + 1)
  }

  return (
    <section className="flex flex-col gap-3" aria-label="Claude Code">
      {offer ? <Offer text={offer} onClose={() => setOffer(null)} /> : null}
      <div
        ref={screen}
        data-testid="code-terminal"
        className="h-[65vh] min-h-80 w-full overflow-hidden rounded-xl border bg-card p-3 font-mono"
      />
      {ended ? null : (
        <div className="flex flex-wrap items-center gap-3 text-sm text-text-secondary">
          <span role="status">
            {connection === "connecting" && "Opening the terminal…"}
            {connection === "connected" && "Connected."}
            {connection === "disconnected" &&
              "The terminal was disconnected. Claude Code is still at work."}
            {connection === "error" && `Can't open the terminal: ${problem}`}
          </span>
          {connection === "disconnected" || connection === "error" ? (
            <Button size="sm" variant="outline" onClick={reconnect}>
              Reconnect
            </Button>
          ) : null}
        </div>
      )}
    </section>
  )
}

/** Something the program wants copied or opened, such as the address of Claude's sign-in page. */
function Offer({ text, onClose }: { text: string; onClose: () => void }) {
  const [done, setDone] = React.useState(false)
  const address = webAddress(text)
  return (
    <div
      role="group"
      aria-label="From the terminal"
      className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
    >
      <p>
        {address ? (
          <>
            The terminal has a link to{" "}
            <span className="font-semibold">{address.host}</span>. Open it only
            if you asked for it.
          </>
        ) : (
          "The terminal wants to copy this text."
        )}
      </p>
      <p className="max-h-32 overflow-y-auto rounded-md bg-muted px-3 py-2 font-mono text-xs break-all whitespace-pre-wrap">
        {text}
      </p>
      <div className="flex flex-wrap gap-2">
        {address ? (
          <Button
            size="sm"
            onClick={() => {
              window.open(address.href, "_blank", "noopener,noreferrer")
              onClose()
            }}
          >
            Open in a new tab
          </Button>
        ) : null}
        <Button
          size="sm"
          variant="outline"
          onClick={() => {
            void navigator.clipboard.writeText(text).then(() => setDone(true))
          }}
        >
          {done ? "Copied" : "Copy"}
        </Button>
        <Button size="sm" variant="ghost" onClick={onClose}>
          Dismiss
        </Button>
      </div>
    </div>
  )
}
