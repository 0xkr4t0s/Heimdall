# 0075 — Tools follow what the chosen AI takes in

- **Status:** Accepted (the owner asked on 2026-12-24 that tools be chosen by the provider in use)
- **Date:** 2026-12-24
- **Related requirements:** AI-018 (new); GEO-019, MV-020, AI-006, AI-011

## Context
Heimdall was built on Claude, which takes text and pictures. Speech in a video was therefore always written down by the local Whisper model first. Other models that can be chosen since [ADR-0060](0060-coding-subscriptions-in-place-of-the-claude-api.md) and [ADR-0074](0074-other-ai-companies-apis-in-place-of-the-claude-api.md) hear. In two runs on a real video the transcript came out garbled, and in one of them it took 17 of 22 minutes.

What a model takes depends on how it is reached. Checked on 2026-12-24:

| Connection | Sound | From |
|------------|-------|------|
| OpenAI API key, `gpt-6.3-astra` | yes, 20 minutes a recording | documentation |
| ChatGPT sign-in, the same model | no | tried on a real account: `subscription_sharing_unsupported_capability`, "supports text, image, and file input"; `video_read` is an "Unsupported tool type", and an upload is "Unauthorized" |
| Gemini API key | yes, within 20 MB a request | documentation |
| OpenRouter | the models whose entry in the list says `audio` | documentation |
| Mistral, the other subscriptions, Claude, Ollama | not known, or no | documentation |

## Decision
- **Hearing belongs to the connection and the model together.** `PlanId::sound` says how much a connection carries, `PlanId::hears` what is known of a model on it, and the operator can correct the second in Settings, not the first. `LlmProvider::hearing` and `LlmSession::hearing` pass it on, and an adapter asks before it chooses its tools.
- **A model that hears gets the sound, any other the transcript.** Geolocating a video opens with one or the other. The transcript tool stays on offer to a model that hears, for exact words.
- **One form of sound:** 16 kHz mono 16-bit WAV, saved by `media_watch` as derived evidence. Only its samples are sent, under a header of Heimdall's own.
- **What a model heard is marked.** A quote no transcript has is kept only with a moment inside a recording the model was given, and says who heard it.
- **Sound follows the case's AI policy**, as text and pictures do. It counts towards the caps, estimated at 32 tokens a second before the provider reports its own figure.

## Alternatives considered
- **Always both:** the transcript costs minutes on a long video, and a wrong one misleads. It is made when a round asks for it.
- **The video file itself:** Astra's `video_read` asks the app for frames and sound, which the rounds already give it. Gemini's OpenAI-compatible endpoint doesn't document video. OpenRouter takes it for some models. Left for a card of its own.
- **Trying sound and falling back on a refusal:** it would send every recording to a provider that then refuses it, and pay for the attempt.

## Consequences
- With the ChatGPT sign-in nothing changes until OpenAI opens it. Then `PlanId::sound` and `PlanId::hears` get an entry each.
- A new model that hears needs the switch in Settings, or a line in `PlanId::hears`.
- Which of the two finds places better isn't measured.
