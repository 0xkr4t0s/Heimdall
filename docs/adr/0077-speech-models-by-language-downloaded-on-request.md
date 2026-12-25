# 0077 — Speech models by language, downloaded when the operator says so

- **Status:** Accepted (the owner asked on 2026-12-25 for the Bengali model, and for a prompt that offers a language's model once the language is detected)
- **Date:** 2026-12-25
- **Related requirements:** AI-019 (new); AI-005, EVD-008, NFR-012; changes one point of [ADR-0018](0018-transcription-with-faster-whisper.md)

## Context
The Whisper `small` model in the image can't write Bengali down. On 68 clips with known transcripts, measured on 2026-12-25 with the pinned faster-whisper on 4 CPU threads, this is the share of words that were wrong:

| Model | Read aloud (16 clips) | With traffic noise (16) | Broadcast (16) | Dialect talk (20) | Time per second of sound |
|---|---|---|---|---|---|
| `small`, told the language | 103% | 104% | 100% | 100% | — |
| `tugstugi_bengaliai-regional-asr_whisper-medium` | 18% | 25% | 38% | 59% | 0.55 s |
| `OmiKhan/bangla-asr-whisper-medium-ct2` | 16% | 24% | 35% | 63% | — |
| IndicConformer (another engine) | 12% | 21% | 51% | 71% | — |
| `large-v3` | about 70% on a few clips | | | | 2 to 3 s |

The dialect clips come from the collection the second model was trained on, from its other part, which flatters its 59%. The broadcast references are captions, so partly wrong themselves.

A model made for one language writes that language whatever it hears, so it can't take the place of `small`. And `small` is not a reliable judge of the language. Of the 68 clips it named Bengali in 55, was less than half sure in 11 of the other 13, and was wrong and more than half sure in 2. Of 10 clips each in neighbouring languages, it took 7 in Assamese for Bengali and was more than half sure.

## Decision
- **A list of models in the code** (`heimdall-adapter-media-transcribe`, `models.rs`): per language a repository on Hugging Face, a fixed revision, and each file's size and SHA-256. Bengali is the first. A language is added once its model was measured against `small` on recordings with known transcripts.
- **Nothing is downloaded unasked.** `media_transcribe` detects the language with `small`. If that language is on the list and its model is on the machine, the model writes the transcript. If it isn't, the run ends without a transcript, because `small`'s words would be made up, and the result offers the model with its size.
- **An unsure detection is a question.** Below a share of 0.5 the result names the likeliest languages, and the screen asks which it is. The languages on the list are always among the choices. A recording without speech is not asked about.
- **The operator's yes is a job of an adapter of its own**, `media_transcribe_language`: it downloads the model if need be and transcribes. Agents and assistants over MCP can't start it, so they can't start a download either.
- **The download goes through egress** (`ctx.http()`), continues where it broke off, and is used only if size and SHA-256 are the expected ones. ADR-0018 turned downloads at run time down because the first run would stall without anybody knowing why. Here the operator asked for it and sees its progress. The engine itself still can't fetch anything.
- **Models are kept in `<evidence>/cache/speech_models/`**, which outlives updates and isn't backed up. Both adapters read it (`ctx.shared_cache_dir`). A missing model is offered again.
- **How such a model is run:** one greedy pass without a retry at a higher temperature, without times from the model (it drops first letters when it writes them) and with room for 440 tokens a stretch (the default cuts Bengali short at 224). The cues' times come from the times of the words. A transcript's `transform` names the repository, the revision and the weights' SHA-256.

## Alternatives considered
- **The Bengali model in the image:** 1.5 GB for everybody, for each language again.
- **Switching without a question whenever the detection says Bengali:** it does that once the model is there. Before, the download is the operator's to decide.
- **`large-v3` for everything:** wrong in about 70% of the Bengali words, and slower than the recording.
- **IndicConformer:** ten times as fast and the best on read speech, but another engine to carry, and the weakest on everyday talk.

## Consequences
- Dialect transcripts are leads to check by ear, not quotes.
- Assamese may be offered the Bengali model. The operator can name the language and start `media_transcribe` with it.
- Translation into English stays with `small`, also for Bengali, and is no better than before.
- The speed on the owner's Mac isn't measured.
