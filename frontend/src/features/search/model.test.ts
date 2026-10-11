import { describe, expect, it } from "vitest"

import type { FusedGroup, ResultOut } from "@/api/gen/types.gen"
import { retryBody } from "@/features/jobs/jobs-page"
import { makeJob } from "@/test/msw"
import {
  cachedThumbs,
  filterGroups,
  frameLabel,
  hitsOf,
  keyframesOf,
  maxFrames,
  scoreParts,
  searchedEngines,
  searchedFrames,
  shaList,
  thumbUrl,
  timecode,
} from "./model"

const A = "a".repeat(64)
const B = "b".repeat(64)

function result(
  kind: string,
  payload: Record<string, unknown>,
  run = "r1"
): ResultOut {
  return {
    id: `${kind}-${String(payload.sha256 ?? payload.rank)}`,
    run_id: run,
    kind,
    payload,
    created_at: "2026-10-10T00:00:00Z",
  }
}

describe("reverse search model (MV-001)", () => {
  it("orders keyframes by their position in the video and labels them by timecode", () => {
    const frames = keyframesOf([
      result("Keyframe", {
        sha256: B,
        timestamp_s: 65.25,
        width: 320,
        height: 180,
      }),
      result("Keyframe", {
        sha256: A,
        timestamp_s: 0,
        width: 320,
        height: 180,
      }),
      result("EchoResult", { step: 1 }),
    ])
    expect(frames.map((f) => f.sha256)).toEqual([A, B])
    expect(timecode(65.25)).toBe("1:05.3")
    expect(frameLabel(frames[1], frames)).toBe("1:05.3")
    const crop = { sha256: "c".repeat(64), cropOf: B }
    expect(frameLabel(crop, [...frames, crop])).toBe("Crop of 1:05.3")
    expect(frameLabel({ sha256: A }, [{ sha256: A }])).toBe("Image 1")
  })

  it("caps frames so frames times engines stays within one job", () => {
    expect(maxFrames(1)).toBe(50)
    expect(maxFrames(2)).toBe(50)
    expect(maxFrames(3)).toBe(33)
  })

  it("keeps only SHA-256 values from the URL", () => {
    expect(shaList([A, "nope", A, B])).toEqual([A, B])
    expect(shaList(A)).toEqual([A])
    expect(shaList(undefined)).toEqual([])
  })

  it("reads frames, engines and hits of a search job", () => {
    const base = makeJob().runs[0]
    const job = makeJob({
      input: {
        max_results: 50,
        each: [{ image_sha256: A }, { image_sha256: B }],
      },
      runs: [
        {
          ...base,
          id: "r1",
          adapter: "revimg_yandex",
          input: { image_sha256: A },
        },
        {
          ...base,
          id: "r2",
          adapter: "revimg_google_lens",
          input: { image_sha256: A },
        },
        {
          ...base,
          id: "r3",
          adapter: "revimg_yandex",
          input: { image_sha256: B },
        },
      ],
    })
    expect(searchedFrames(job)).toEqual([A, B])
    expect(searchedEngines(job)).toEqual([
      "revimg_yandex",
      "revimg_google_lens",
    ])
    const [hit] = hitsOf(
      [result("RevImgHit", { rank: 1, page_url: "https://x.test/" }, "r2")],
      job.runs
    )
    expect(hit.adapter).toBe("revimg_google_lens")
  })

  it("retries only the failed frames and engines of a frames-by-engines job", () => {
    const base = makeJob().runs[0]
    const job = makeJob({
      status: "partial",
      recipe: "reverse_video_search",
      input: {
        max_results: 50,
        each: [{ image_sha256: A }, { image_sha256: B }],
      },
      runs: [
        {
          ...base,
          id: "r1",
          adapter: "revimg_yandex",
          status: "succeeded",
          input: { image_sha256: A, max_results: 50 },
        },
        {
          ...base,
          id: "r2",
          adapter: "revimg_yandex",
          status: "failed",
          input: { image_sha256: B, max_results: 50 },
        },
      ],
    })
    expect(retryBody(job)).toEqual({
      adapters: ["revimg_yandex"],
      input: { max_results: 50 },
      each: [{ image_sha256: B }],
      recipe: "reverse_video_search",
    })
    const plain = makeJob({ status: "failed" })
    expect(retryBody(plain)).toEqual({
      adapters: ["demo_echo"],
      input: { message: "hello" },
      recipe: null,
    })
  })
})

describe("fused results (MV-004/005)", () => {
  const score = {
    engines: 2,
    frames: 1,
    exact: false,
    engine_points: 4,
    frame_points: 1,
    exact_points: 0,
    total: 5,
  }
  const group = (
    key: string,
    engines: string[],
    frames: string[],
    thumb?: string
  ): FusedGroup => ({
    key,
    canonical_url: key,
    page_url: key,
    engines,
    frames,
    match_types: ["unknown"],
    best_rank: 1,
    urls: [key],
    hits: engines.map((engine) => ({
      engine,
      frame_sha256: frames[0],
      rank: 1,
      page_url: key,
      match_type: "unknown",
    })),
    score,
    thumb_url: thumb,
    thumb_sha256: thumb ? "9".repeat(64) : null,
  })

  it("spells out the score's parts", () => {
    expect(scoreParts(score)).toEqual(["4 for 2 engines", "1 for 1 frame"])
    expect(
      scoreParts({ ...score, exact: true, exact_points: 2.5, total: 7.5 })
    ).toEqual(["4 for 2 engines", "1 for 1 frame", "2.5 exact match"])
  })

  it("filters groups by engine adapter and by frame", () => {
    const groups = [
      group("https://a.example/", ["yandex"], [A]),
      group("https://b.example/", ["google_lens", "yandex"], [B]),
    ]
    expect(filterGroups(groups, null, null)).toHaveLength(2)
    expect(
      filterGroups(groups, "revimg_google_lens", null).map((g) => g.key)
    ).toEqual(["https://b.example/"])
    expect(filterGroups(groups, "revimg_yandex", A).map((g) => g.key)).toEqual([
      "https://a.example/",
    ])
  })

  it("knows which thumbnails the case holds and proxies them through the API", () => {
    const cached = cachedThumbs(
      [result("Thumbnail", { url: "https://cdn.example/1", sha256: A })],
      [
        group("https://a.example/", ["yandex"], [A], "https://cdn.example/2"),
        group("https://b.example/", ["yandex"], [A]),
      ]
    )
    expect([...cached].sort()).toEqual([
      "https://cdn.example/1",
      "https://cdn.example/2",
    ])
    expect(thumbUrl("C1", "https://cdn.example/i?id=1&n=13")).toBe(
      "/api/thumbs?case_id=C1&url=https%3A%2F%2Fcdn.example%2Fi%3Fid%3D1%26n%3D13"
    )
  })
})
