import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import {
  Link,
  useCanGoBack,
  useNavigate,
  useRouter,
} from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  rejectCandidateMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CandidateView, ClueView, GeointState } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Segmented } from "@/components/segmented"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { cn } from "@/lib/utils"
import { FINAL_STATUS, toolName } from "./agent"
import {
  challengeOf,
  comparedFrame,
  comparedRegions,
  nextUnmarked,
  offersFor,
  OWN_NOTE_LIMIT,
  placeClues,
  rejectReason,
  subjectBox,
  tally,
  VERDICT_LABEL,
  VERDICTS,
  type Offer,
  type Verdict,
} from "./check"
import { CloseUp, ComparePicture, type NumberedRegion } from "./compare-picture"
import { ConfirmLocationDialog } from "./confirm-location"
import { viewPositions } from "./layers"
import {
  boxToPercent,
  candidateName,
  centreOf,
  clueName,
  describeStep,
  evidenceUrl,
  formatDistance,
  formatLatLon,
  label,
  scoreParts,
  sortCandidates,
  type Bbox,
} from "./model"
import { FromAgent, inputClass, useGeointMutation } from "./parts"
import { NO_BOX, readRegion, RegionFields } from "./picture"
import {
  NoReferences,
  readAccuracy,
  ReferenceGrid,
  useConfirmLocation,
  useReferences,
} from "./references"
import { useInvestigation } from "./use-investigation"
import { usePlaceCheck, type PlaceCheckHandle } from "./use-place-check"

// UI-008, GEO-012 (docs/13-geolocation.md §11.3): checking a location. The subject and a reference
// large and side by side, each clue of the place as a pair of close-ups to mark, and the agent's
// reasoning closed until it is asked for. A place that has clues is confirmed only here.

export function CheckPage({
  caseId,
  investigationId,
  candidateId,
}: {
  caseId: string
  investigationId: string
  candidateId?: string
}) {
  const { state, toolTitles } = useInvestigation(investigationId)
  const navigate = useNavigate()
  const router = useRouter()
  const canGoBack = useCanGoBack()
  // Back to wherever the check was opened from: the workspace, or the list of what waits.
  const back = () => {
    if (canGoBack) router.history.back()
    else
      void navigate({
        to: "/cases/$caseId/geolocate/$investigationId",
        params: { caseId, investigationId },
      })
  }

  if (!state.data)
    return state.isError ? (
      <Nothing
        caseId={caseId}
        title="Investigation not available"
        text={errorMessage(state.error)}
      />
    ) : (
      <div className="flex h-svh flex-col gap-3 p-4">
        <Skeleton className="h-12 w-full" />
        <Skeleton className="flex-1" />
      </div>
    )
  const { investigation: inv, candidates } = state.data
  if (inv.case_id !== caseId)
    return (
      <Nothing
        caseId={caseId}
        title="Investigation not available"
        text="It belongs to another case."
      />
    )

  const open = sortCandidates(candidates).filter((c) => c.status === "proposed")
  const current =
    candidates.find((c) => c.id === candidateId && c.status !== "confirmed") ??
    open[0]
  if (FINAL_STATUS.has(inv.status) || !current)
    return (
      <Nothing
        caseId={caseId}
        investigationId={investigationId}
        title="Nothing to check here"
        text={
          inv.status === "confirmed"
            ? "This investigation already has its confirmed location."
            : inv.status === "closed"
              ? "The investigation is closed. Reopen it to confirm a location."
              : "No place is left on the shortlist."
        }
      />
    )

  return (
    <LoadedPlace
      key={current.id}
      state={state.data}
      candidate={current}
      // One that a clue ruled out can still be checked, when it was opened by name.
      places={open.includes(current) ? open : [...open, current]}
      toolTitles={toolTitles}
      onBack={back}
      onRejected={() => {
        const next = open.find((c) => c.id !== current.id)
        if (!next) back()
        else
          void navigate({
            to: "/cases/$caseId/geolocate/$investigationId/check",
            params: { caseId, investigationId },
            search: { candidate: next.id },
            replace: true,
          })
      }}
    />
  )
}

function Nothing({
  caseId,
  investigationId,
  title,
  text,
}: {
  caseId: string
  investigationId?: string
  title: string
  text: string
}) {
  const link = "text-accent-foreground hover:underline"
  return (
    <div className="px-6 py-10 md:px-10">
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>{title}</EmptyTitle>
          <EmptyDescription>{text}</EmptyDescription>
        </EmptyHeader>
        {investigationId ? (
          <Link
            to="/cases/$caseId/geolocate/$investigationId"
            params={{ caseId, investigationId }}
            className={link}
          >
            Open the investigation
          </Link>
        ) : (
          <Link
            to="/cases/$caseId/evidence"
            params={{ caseId }}
            className={link}
          >
            Back to the case's evidence
          </Link>
        )}
      </Empty>
    </div>
  )
}

const without = <T,>(record: Record<string, T>, key: string) =>
  Object.fromEntries(Object.entries(record).filter(([k]) => k !== key))

/** Keys mean something here only while nobody types and no dialog is open. */
function keysAreFree(e: KeyboardEvent): boolean {
  if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return false
  const at = e.target instanceof Element ? e.target : null
  if (at?.closest("input, textarea, select, video, [contenteditable]"))
    return false
  return !document.querySelector("[role=dialog], [role=alertdialog]")
}

type PlaceProps = {
  state: GeointState
  candidate: CandidateView
  places: CandidateView[]
  toolTitles: Record<string, string>
  onBack: () => void
  onRejected: () => void
}

/** The check once its saved marks are read, so that none is asked for twice. */
function LoadedPlace(props: PlaceProps) {
  const check = usePlaceCheck(props.candidate.id)
  if (check.loaded) return <CheckPlace {...props} check={check} />
  const { investigation: inv } = props.state
  return (
    <div className="flex min-h-svh flex-col">
      <Header
        inv={inv}
        candidate={props.candidate}
        places={props.places}
        onBack={props.onBack}
      />
      <div className="flex flex-1 flex-col gap-3 px-5 py-3">
        {check.loadError ? (
          <p role="alert" className="text-sm text-destructive">
            Your marks on this place couldn't be read:{" "}
            {errorMessage(check.loadError)}{" "}
            <Button
              size="xs"
              variant="outline"
              onClick={() => void check.load()}
            >
              Try again
            </Button>
          </p>
        ) : (
          <Skeleton className="flex-1" />
        )}
      </div>
    </div>
  )
}

function CheckPlace({
  state,
  candidate,
  places,
  toolTitles,
  onBack,
  onRejected,
  check,
}: PlaceProps & { check: PlaceCheckHandle }) {
  const { investigation: inv, steps } = state
  const caseId = inv.case_id
  const { place, change, unsaved, failure } = check
  const name = candidateName(candidate)
  const clues = placeClues(candidate, state.clues)
  const [picked, setPicked] = React.useState<string | null>(null)
  const selected =
    clues.find((c) => c.id === picked) ??
    clues.find((c) => !place.marks[c.id]) ??
    clues[0]
  const [confirming, setConfirming] = React.useState(false)
  const [rejecting, setRejecting] = React.useState(false)
  const list = React.useRef<HTMLUListElement>(null)

  const nameTool = React.useCallback(
    (id: string) => toolName(id, toolTitles),
    [toolTitles]
  )
  const { evidence, choices } = useReferences(inv, steps, nameTool)
  const offers = React.useMemo(
    () => offersFor(candidate, choices, viewPositions(steps)),
    [candidate, choices, steps]
  )
  const reference =
    place.reference === undefined
      ? offers.find((o) => !o.elsewhere)
      : offers.find((o) => o.sha256 === place.reference)
  /** Where a clue is in the reference. */
  const inReference = (clue: ClueView): Bbox | null =>
    (reference && place.regions[clue.id]?.[reference.sha256]) ?? null

  // A clue read from a frame is compared on that frame; a video has no single picture itself.
  const pictureOf = (clue: ClueView | undefined) =>
    clue?.frame_sha256 ??
    (inv.subject_kind === "video" ? null : inv.subject_sha256)
  const subjectPicture = pictureOf(selected)
  const numbered = clues.map((clue, i) => ({ clue, number: i + 1 }))
  const number = selected ? clues.indexOf(selected) + 1 : 0
  const regions = (
    boxOf: (clue: ClueView) => Bbox | null | undefined
  ): NumberedRegion[] =>
    numbered.flatMap(({ clue, number }) => {
      const box = boxOf(clue)
      return box ? [{ id: clue.id, number, name: clueName(clue), box }] : []
    })

  const left = clues.filter((c) => !place.marks[c.id]).length
  const { value: accuracy, invalid: badAccuracy } = readAccuracy(
    place.accuracy ?? (candidate.radius_m ? String(candidate.radius_m) : "")
  )
  const note = place.note.trim()

  const confirm = useConfirmLocation(inv, onBack)
  const reject = useGeointMutation(inv.id, rejectCandidateMutation(), () => {
    toast.success(`Ruled out ${name}`)
    setRejecting(false)
    onRejected()
  })

  const select = (id: string) => {
    setPicked(id)
    list.current
      ?.querySelector(`[data-clue="${CSS.escape(id)}"]`)
      ?.scrollIntoView?.({ block: "nearest" })
  }
  /** The picture on show stays once something was compared on it, also when a better one comes in. */
  const shown = reference ? { reference: reference.sha256 } : {}
  /** Marks a clue and goes on to the next one without a mark; the same mark again takes it off. */
  const mark = (clue: ClueView, verdict: Verdict) => {
    const { marks } = change(
      (p) => ({
        ...p,
        ...shown,
        marks:
          p.marks[clue.id]?.verdict === verdict
            ? without(p.marks, clue.id)
            : {
                ...p.marks,
                [clue.id]: { verdict, against: reference?.sha256 ?? null },
              },
      }),
      clue.id
    )
    select((marks[clue.id] && nextUnmarked(clues, marks, clue.id)) || clue.id)
  }
  const setRegion = (clue: ClueView, picture: string, box: Bbox | null) =>
    change((p) => {
      const others = without(p.regions[clue.id] ?? {}, picture)
      return {
        ...p,
        ...(picture === reference?.sha256 ? shown : {}),
        regions: {
          ...p.regions,
          [clue.id]: box ? { ...others, [picture]: box } : others,
        },
      }
    }, clue.id)

  const onKey = React.useEffectEvent((e: KeyboardEvent) => {
    if (!keysAreFree(e)) return
    const verdict = VERDICTS[Number(e.key) - 1]
    const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key]
    if (e.key === "Escape") onBack()
    else if (verdict && selected && !e.repeat) mark(selected, verdict)
    else if (step && clues.length > 1)
      select(clues[(number - 1 + step + clues.length) % clues.length].id)
    else return
    e.preventDefault()
  })
  React.useEffect(() => {
    // Before a dialog hears the same key: Esc that closes one must not leave the screen too.
    window.addEventListener("keydown", onKey, true)
    return () => window.removeEventListener("keydown", onKey, true)
  }, [])

  return (
    // The pictures take what the rest leaves, so that on a laptop one row of clues fits under them.
    <div className="flex min-h-svh flex-col [--picture-h:max(18rem,calc(100svh-34rem))] max-md:min-h-[calc(100svh-3rem)] max-md:[--picture-h:15rem]">
      <Header inv={inv} candidate={candidate} places={places} onBack={onBack} />
      <div className="flex flex-1 flex-col gap-3 px-5 py-3">
        <div className="grid items-end gap-3 md:grid-cols-2">
          <section aria-label="Your picture" className="flex min-w-0 flex-col">
            <div className="flex min-h-10 items-center gap-2 pb-2">
              <h2 className="text-base font-semibold">
                {inv.subject_kind === "video" ? "Your video" : "Your picture"}
              </h2>
              <span className="min-w-0 truncate font-mono text-xs text-muted-foreground">
                {inv.title}
              </span>
            </div>
            {subjectPicture ? (
              <ComparePicture
                key={subjectPicture}
                src={evidenceUrl(subjectPicture, caseId)}
                alt="Your picture"
                testId="check-subject"
                regions={regions((c) =>
                  pictureOf(c) === subjectPicture
                    ? subjectBox(c, place, subjectPicture)
                    : null
                )}
                selectedId={selected?.id ?? null}
                onSelect={select}
                onDraw={
                  selected
                    ? (box) => setRegion(selected, subjectPicture, box)
                    : undefined
                }
              />
            ) : (
              <video
                src={evidenceUrl(inv.subject_sha256, caseId)}
                controls
                preload="metadata"
                aria-label="Your video"
                className="h-(--picture-h) w-full rounded-lg bg-media"
              />
            )}
          </section>
          <section aria-label="Compared with" className="flex min-w-0 flex-col">
            <ReferencePicker
              caseId={caseId}
              offers={offers}
              reference={reference}
              onPick={(sha256) => change((p) => ({ ...p, reference: sha256 }))}
            />
            {reference ? (
              <ComparePicture
                key={reference.sha256}
                src={evidenceUrl(reference.sha256, caseId)}
                alt={`Reference: ${reference.name}`}
                testId="check-reference"
                regions={regions(inReference)}
                selectedId={selected?.id ?? null}
                onSelect={select}
                onDraw={
                  selected
                    ? (box) => setRegion(selected, reference.sha256, box)
                    : undefined
                }
              />
            ) : (
              <div className="flex h-(--picture-h) items-center justify-center rounded-lg border border-dashed p-6 text-center">
                {offers.length ? (
                  <p className="text-sm text-muted-foreground">
                    No picture chosen. Choose one that shows this place, or
                    judge the clues against what you know and say so in the
                    note.
                  </p>
                ) : (
                  <NoReferences evidence={evidence} />
                )}
              </div>
            )}
          </section>
        </div>

        {selected ? (
          <div className="flex flex-wrap items-start gap-x-4 gap-y-1 text-sm text-muted-foreground">
            <p>
              {!subjectPicture
                ? `Play the video to find clue ${number}.`
                : !subjectBox(selected, place, subjectPicture)
                  ? `Clue ${number} has no region yet. Drag over it in your picture.`
                  : !reference
                    ? `Clue ${number} is marked in your picture.`
                    : inReference(selected)
                      ? `Clue ${number} is marked in both pictures. Drag again to change a region.`
                      : `Drag over clue ${number} in the reference to line up its close-ups.`}
            </p>
            {subjectPicture ? (
              <details key={selected.id}>
                <summary className="cursor-pointer">
                  Regions of clue {number} as numbers
                </summary>
                <div className="grid gap-3 py-2 sm:grid-cols-2">
                  <RegionNumbers
                    legend={`Clue ${number} in your picture, in percent`}
                    box={subjectBox(selected, place, subjectPicture)}
                    onBox={(box) => setRegion(selected, subjectPicture, box)}
                  />
                  {reference ? (
                    <RegionNumbers
                      key={reference.sha256}
                      legend={`Clue ${number} in the reference, in percent`}
                      box={inReference(selected)}
                      onBox={(box) =>
                        setRegion(selected, reference.sha256, box)
                      }
                    />
                  ) : null}
                </div>
              </details>
            ) : null}
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">
            This place has no clues to judge. Compare the pictures, then confirm
            it with the part you compared.
          </p>
        )}

        {clues.length ? (
          <ul
            ref={list}
            aria-label="Clues of this place"
            className="grid grid-cols-[repeat(auto-fit,minmax(18rem,1fr))] gap-3"
          >
            {numbered.map(({ clue, number }) => {
              const picture = pictureOf(clue)
              const there = inReference(clue)
              return (
                <ClueCard
                  key={clue.id}
                  clue={clue}
                  number={number}
                  selected={clue.id === selected?.id}
                  verdict={place.marks[clue.id]?.verdict}
                  onSelect={() => select(clue.id)}
                  onMark={(verdict) => mark(clue, verdict)}
                >
                  {picture ? (
                    <CloseUp
                      key={picture}
                      src={evidenceUrl(picture, caseId)}
                      alt={`Clue ${number} in your picture`}
                      box={subjectBox(clue, place, picture)}
                      caption={
                        subjectBox(clue, place, picture)
                          ? undefined
                          : "Whole picture"
                      }
                    />
                  ) : null}
                  {reference ? (
                    <CloseUp
                      key={reference.sha256}
                      src={evidenceUrl(reference.sha256, caseId)}
                      alt={`Clue ${number} in the reference`}
                      box={there}
                      caption={there ? undefined : "Whole picture"}
                    />
                  ) : null}
                </ClueCard>
              )
            })}
          </ul>
        ) : null}

        <Reasoning
          state={state}
          candidate={candidate}
          clues={clues}
          nameTool={nameTool}
        />
      </div>

      <footer className="bottom-0 flex flex-wrap items-end gap-x-4 gap-y-2 border-t bg-card px-5 py-2.5 md:sticky">
        {clues.length ? (
          <>
            <label className="flex w-36 flex-col gap-1 text-xs font-medium">
              Accuracy in metres
              <input
                inputMode="decimal"
                value={
                  place.accuracy ??
                  (candidate.radius_m ? String(candidate.radius_m) : "")
                }
                onChange={(e) => {
                  const { value } = e.target
                  change((p) => ({ ...p, accuracy: value }))
                }}
                aria-invalid={badAccuracy}
                placeholder="Optional"
                className={cn(inputClass, "font-mono tabular-nums")}
              />
            </label>
            <label className="flex min-w-56 flex-1 flex-col gap-1 text-xs font-medium">
              What convinces you, or explains a difference
              <input
                value={place.note}
                maxLength={OWN_NOTE_LIMIT}
                onChange={(e) => {
                  const { value } = e.target
                  change((p) => ({ ...p, note: value }))
                }}
                placeholder="Optional"
                className={inputClass}
              />
            </label>
          </>
        ) : (
          <div className="flex-1" />
        )}
        <div className="flex flex-wrap items-center justify-end gap-x-3 gap-y-2">
          {failure ? (
            <p role="alert" className="text-sm text-destructive">
              {unsaved === 1
                ? "Your marks on 1 clue aren't saved: "
                : `Your marks on ${unsaved} clues aren't saved: `}
              {failure}{" "}
              <Button
                size="xs"
                variant="outline"
                onClick={() => void check.save()}
              >
                Try again
              </Button>
            </p>
          ) : null}
          <p
            role={badAccuracy ? "alert" : "status"}
            className={cn(
              "text-sm",
              badAccuracy ? "text-destructive" : "text-muted-foreground"
            )}
          >
            {badAccuracy
              ? "The accuracy is a number of metres above zero."
              : !clues.length
                ? null
                : left === clues.length
                  ? "Judge each clue first. Your marks are saved as you make them."
                  : tally(clues, place.marks)}
          </p>
          {candidate.status === "proposed" ? (
            <Button variant="outline" onClick={() => setRejecting(true)}>
              Not this place
            </Button>
          ) : null}
          {clues.length ? (
            <Button
              disabled={
                left > 0 ||
                badAccuracy ||
                // The bundle lists the marks as the server has them.
                unsaved > 0 ||
                // What it was compared with isn't known until the pictures are read.
                evidence.isPending ||
                confirm.isPending
              }
              onClick={() => {
                const against = reference?.sha256 ?? null
                // A video is compared on one of its frames, or on none.
                const frame =
                  inv.subject_kind === "video"
                    ? comparedFrame(
                        clues,
                        place,
                        against,
                        inv.subject_sha256,
                        evidence.data ?? []
                      )
                    : null
                const whole = inv.subject_kind === "video" && frame === null
                const boxes = comparedRegions(
                  frame ? clues.filter((c) => c.frame_sha256 === frame) : clues,
                  place,
                  frame ?? inv.subject_sha256,
                  against
                )
                confirm.mutate({
                  path: { candidate_id: candidate.id },
                  body: {
                    accuracy_m: accuracy,
                    ...(frame ? { subject_frame_sha256: frame } : {}),
                    subject_box: whole ? null : boxes.subject,
                    reference_sha256: against,
                    reference_box: whole ? null : boxes.reference,
                    note,
                  },
                })
              }}
            >
              <span className="max-w-64 truncate">
                {confirm.isPending
                  ? "Saving the bundle…"
                  : left > 0
                    ? `Confirm (${left} left to judge)`
                    : `Confirm ${name}`}
              </span>
            </Button>
          ) : (
            <Button onClick={() => setConfirming(true)}>
              Confirm location
            </Button>
          )}
        </div>
      </footer>

      {confirming ? (
        <ConfirmLocationDialog
          onClose={() => setConfirming(false)}
          onConfirmed={onBack}
          investigation={inv}
          candidate={candidate}
          clues={state.clues}
          steps={steps}
          toolName={nameTool}
          initialReference={reference?.sha256 ?? null}
        />
      ) : null}
      <ConfirmDialog
        open={rejecting}
        onOpenChange={setRejecting}
        title={`Rule out ${name}?`}
        description="It stays on the map and in the trail, marked as ruled out, with your marks and note as the reason. This can't be undone, but you can add the place again."
        confirmLabel="Rule it out"
        pending={reject.isPending}
        onConfirm={() =>
          reject.mutate({
            path: { candidate_id: candidate.id },
            body: {
              reason: rejectReason(
                note,
                clues,
                place.marks,
                reference?.sha256 ?? null,
                (sha256) => offers.find((o) => o.sha256 === sha256)?.name
              ),
            },
          })
        }
      />
    </div>
  )
}

function Header({
  inv,
  candidate,
  places,
  onBack,
}: {
  inv: GeointState["investigation"]
  candidate: CandidateView
  places: CandidateView[]
  onBack: () => void
}) {
  const params = { caseId: inv.case_id, investigationId: inv.id }
  const kase = useQuery(getCaseOptions({ path: { case_id: inv.case_id } }))
  const centre = centreOf(candidate.geom)
  return (
    <header className="flex flex-wrap items-center gap-x-5 gap-y-2 border-b bg-card px-5 py-2.5">
      <div className="flex min-w-0 flex-col gap-0.5">
        <nav
          aria-label="Breadcrumb"
          className="flex gap-1.5 text-xs text-muted-foreground"
        >
          <Link
            to="/cases/$caseId"
            params={params}
            className="max-w-56 truncate hover:text-foreground"
          >
            {kase.data?.title ?? "Case"}
          </Link>
          <span aria-hidden="true">/</span>
          <Link
            to="/cases/$caseId/geolocate/$investigationId"
            params={params}
            className="max-w-56 truncate hover:text-foreground"
          >
            {inv.title || "Investigation"}
          </Link>
        </nav>
        <h1 className="truncate text-lg font-semibold tracking-tight">
          Is this {candidateName(candidate)}?
        </h1>
        <p className="font-mono text-xs text-muted-foreground tabular-nums">
          {centre ? formatLatLon(centre) : "No position"}
          {candidate.radius_m
            ? `, good to ${formatDistance(candidate.radius_m)}`
            : ""}
        </p>
      </div>
      <nav
        aria-label="Places that fit"
        className="relative flex min-w-0 flex-1 basis-80 gap-1.5 overflow-x-auto p-1"
      >
        {places.map((c) => {
          const on = c.id === candidate.id
          return (
            <Link
              key={c.id}
              to="/cases/$caseId/geolocate/$investigationId/check"
              params={params}
              search={{ candidate: c.id }}
              replace
              aria-current={on ? "page" : undefined}
              className={cn(
                "flex h-8 shrink-0 items-center gap-2 rounded-lg border px-3 text-sm",
                on ? "border-primary bg-accent font-semibold" : "bg-card"
              )}
            >
              <span className="max-w-48 truncate">{candidateName(c)}</span>
              {c.score != null ? (
                <span className="font-mono text-xs font-normal text-muted-foreground tabular-nums">
                  <span className="sr-only">score </span>
                  {c.score.toFixed(2)}
                </span>
              ) : null}
            </Link>
          )
        })}
      </nav>
      <Button variant="outline" onClick={onBack}>
        Back <Kbd>Esc</Kbd>
      </Button>
    </header>
  )
}

/** How many pictures stand beside "Compared with"; the rest are in the dialog. */
const TABS = 3

function ReferencePicker({
  caseId,
  offers,
  reference,
  onPick,
}: {
  caseId: string
  offers: Offer[]
  reference: Offer | undefined
  onPick: (sha256: string | null) => void
}) {
  const [choosing, setChoosing] = React.useState(false)
  const pick = (sha256: string | null) => {
    setChoosing(false)
    onPick(sha256)
  }
  let tabs = offers.slice(0, TABS)
  if (reference && !tabs.includes(reference))
    tabs = [...tabs.slice(0, TABS - 1), reference]
  return (
    <div className="flex min-h-10 flex-wrap items-center gap-2 pb-2">
      <h2 className="text-base font-semibold">Compared with</h2>
      {offers.length ? (
        <>
          <Segmented
            label="Reference"
            value={reference?.sha256 ?? ""}
            options={tabs.map((o) => ({
              value: o.sha256,
              label: o.name.length > 30 ? `${o.name.slice(0, 29)}…` : o.name,
            }))}
            onChange={pick}
          />
          <Button size="sm" variant="outline" onClick={() => setChoosing(true)}>
            All pictures ({offers.length})
          </Button>
        </>
      ) : null}
      {choosing ? (
        <Dialog open onOpenChange={setChoosing}>
          <DialogContent className="sm:max-w-3xl">
            <DialogHeader>
              <DialogTitle>Compare with another picture</DialogTitle>
              <DialogDescription>
                Pictures taken at this place come first. Your marks stay when
                you change the picture.
              </DialogDescription>
            </DialogHeader>
            <ReferenceGrid
              caseId={caseId}
              pictures={offers}
              selected={reference?.sha256 ?? ""}
              onPick={pick}
              className="max-h-[60svh] sm:grid-cols-4"
            />
            <Button
              variant="outline"
              className="justify-self-start"
              onClick={() => pick(null)}
            >
              None of these
            </Button>
          </DialogContent>
        </Dialog>
      ) : null}
    </div>
  )
}

/** A region typed as percentages. What is typed stays while it isn't a region yet. */
function RegionNumbers({
  legend,
  box,
  onBox,
}: {
  legend: string
  box: Bbox | null
  onBox: (box: Bbox | null) => void
}) {
  const shown = box ? boxToPercent(box) : NO_BOX
  // Typed over this box; once the picture has another one, that is what the fields say.
  const over = shown.join()
  const [typed, setTyped] = React.useState<{
    over: string
    percent: string[]
  } | null>(null)
  const percent = typed?.over === over ? typed.percent : shown
  return (
    <RegionFields
      legend={legend}
      percent={percent}
      invalid={readRegion(percent).invalid}
      onPercent={(next) => {
        const read = readRegion(next)
        // A region on its way (or cleared) is kept here; a whole one goes to the picture.
        setTyped(read.box ? null : { over, percent: next })
        if (read.box) onBox(read.box)
        else if (!read.invalid) onBox(null)
      }}
    />
  )
}

const VERDICT_STYLE: Record<Verdict, string> = {
  same: "border-success bg-success text-background hover:bg-success hover:text-background dark:border-success dark:bg-success dark:hover:bg-success",
  different:
    "border-destructive bg-destructive text-background hover:bg-destructive hover:text-background dark:border-destructive dark:bg-destructive dark:hover:bg-destructive",
  cant_tell:
    "border-muted-foreground bg-muted-foreground text-background hover:bg-muted-foreground hover:text-background dark:border-muted-foreground dark:bg-muted-foreground dark:hover:bg-muted-foreground",
}

function ClueCard({
  clue,
  number,
  selected,
  verdict,
  onSelect,
  onMark,
  children,
}: {
  clue: ClueView
  number: number
  selected: boolean
  verdict: Verdict | undefined
  onSelect: () => void
  onMark: (verdict: Verdict) => void
  /** The close-ups. */
  children: React.ReactNode
}) {
  return (
    <li
      data-clue={clue.id}
      className={cn(
        // Clear of the footer that stays in view.
        "flex max-w-2xl min-w-0 scroll-mb-24 flex-col gap-2.5 rounded-xl border bg-card p-3",
        selected && "border-primary shadow-[0_0_0_1px_var(--primary)]"
      )}
    >
      <button
        type="button"
        aria-pressed={selected}
        onClick={onSelect}
        className="flex flex-1 flex-col items-start gap-0.5 rounded-sm text-left"
      >
        <span className="flex flex-wrap items-baseline gap-x-2">
          <span className="text-base font-semibold">
            {number}. {label(clue.type)}
          </span>
          <FromAgent origin={clue.origin} />
        </span>
        <span className="text-sm break-words text-text-secondary">
          {clueName(clue)}
        </span>
      </button>
      <div className="flex gap-1.5">{children}</div>
      <div
        role="group"
        aria-label={`Clue ${number}: is it the same?`}
        className="flex gap-1.5"
      >
        {VERDICTS.map((v, i) => (
          <Button
            key={v}
            variant="outline"
            aria-pressed={v === verdict}
            onClick={() => onMark(v)}
            className={cn(
              "min-w-0 flex-1 px-1.5",
              v === verdict && VERDICT_STYLE[v]
            )}
          >
            {VERDICT_LABEL[v]}
            {selected ? <Kbd>{i + 1}</Kbd> : null}
          </Button>
        ))}
      </div>
    </li>
  )
}

/** A key that does the same; for the eye only, since the keys are named in the docs. */
function Kbd({ children }: { children: React.ReactNode }) {
  return (
    <kbd
      aria-hidden="true"
      className="rounded-[4px] border border-current px-1 font-mono text-xs leading-4 opacity-70"
    >
      {children}
    </kbd>
  )
}

/** Closed until it is asked for, so that the pictures are looked at first (ADR-0052). */
function Reasoning({
  state,
  candidate: c,
  clues,
  nameTool,
}: {
  state: GeointState
  candidate: CandidateView
  clues: ClueView[]
  nameTool: (id: string) => string
}) {
  const [open, setOpen] = React.useState(false)
  const id = React.useId()
  const challenge = challengeOf(c, state.steps)
  const agents = c.origin === "ai" || challenge !== null
  if (!agents && !c.reasoning) return null
  const against =
    challenge &&
    describeStep(challenge, {
      clue: (id) => id,
      candidate: () => candidateName(c),
      tool: nameTool,
    })
  const numbers = (ids: string[]) =>
    clues
      .flatMap((clue, i) => (ids.includes(clue.id) ? [String(i + 1)] : []))
      .join(", ") || "none"
  const parts = scoreParts(c)
  return (
    <div className="flex flex-col items-start gap-2">
      <Button
        variant="outline"
        aria-expanded={open}
        aria-controls={id}
        onClick={() => setOpen(!open)}
      >
        {open ? "Hide" : "Show"} {agents ? "the agent's" : "your"} reasoning
      </Button>
      <section
        id={id}
        hidden={!open}
        aria-label="Reasoning"
        className="flex max-w-3xl flex-col gap-2 rounded-xl border bg-card px-3.5 py-3"
      >
        {c.reasoning ? <p>{c.reasoning}</p> : null}
        {clues.length ? (
          <p className="text-sm text-muted-foreground">
            Clues for it: {numbers(c.supports)}. Clues against it:{" "}
            {numbers(c.contradicts)}.
          </p>
        ) : null}
        {against ? (
          <div className="flex flex-col gap-1">
            <h3 className="text-sm font-semibold">{against.title}</h3>
            {against.detail ? <p>{against.detail}</p> : null}
            <ul className="list-disc pl-5 text-sm text-muted-foreground">
              {against.notes?.map((n) => (
                <li key={n}>{n}</li>
              ))}
            </ul>
          </div>
        ) : null}
        {parts.length ? (
          <p className="text-sm text-muted-foreground tabular-nums">
            Score {c.score?.toFixed(2)}:{" "}
            {parts
              .map(
                (p) =>
                  `${p.name} ${p.value > 0 ? "+" : "−"}${Math.abs(p.value).toFixed(2)}`
              )
              .join(", ")}
          </p>
        ) : null}
      </section>
    </div>
  )
}
