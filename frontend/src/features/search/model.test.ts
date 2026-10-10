import { describe, expect, it } from "vitest"

import type { ResultOut } from "@/api/gen/types.gen"
import { retryBody } from "@/features/jobs/jobs-page"
import { makeJob } from "@/test/msw"
import {
  frameLabel,
  hitsOf,
  keyframesOf,
  maxFrames,
  searchedEngines,
  searchedFrames,
  shaList,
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
