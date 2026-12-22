import * as React from "react"

import { parseText, type Words } from "./model"

function Line({ words }: { words: Words }) {
  return words.map((w, n) =>
    w.bold ? <strong key={n}>{w.text}</strong> : <span key={n}>{w.text}</span>
  )
}

const HEADING = {
  1: "text-xl font-semibold tracking-tight",
  2: "text-lg font-semibold",
  3: "text-base font-semibold",
}

/** The operator's words as the report shows them. Nothing in them is ever read as HTML. */
export function TextView({ text }: { text: string }) {
  return (
    <div className="flex max-w-[75ch] flex-col gap-2.5 break-words">
      {parseText(text).map((part, n) => {
        if (part.kind === "heading") {
          // The page has the h1 and the dossier's title is the h2.
          const Heading = (["h3", "h4", "h5"] as const)[part.level - 1]
          return (
            <Heading
              key={n}
              dir="auto"
              data-end={part.end}
              className={HEADING[part.level]}
            >
              <Line words={part.words} />
            </Heading>
          )
        }
        if (part.kind === "list")
          return (
            <ul key={n} className="list-disc pl-5">
              {part.lines.map((line) => (
                <li key={line.end} dir="auto" data-end={line.end}>
                  <Line words={line.words} />
                </li>
              ))}
            </ul>
          )
        return (
          <p key={n} dir="auto">
            {part.lines.map((line, i) => (
              <React.Fragment key={line.end}>
                {i > 0 ? <br /> : null}
                <span data-end={line.end}>
                  <Line words={line.words} />
                </span>
              </React.Fragment>
            ))}
          </p>
        )
      })}
    </div>
  )
}
