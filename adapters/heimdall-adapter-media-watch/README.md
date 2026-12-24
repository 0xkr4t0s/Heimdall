# heimdall-adapter-media-watch

The adapter `media_watch` (MV-020, card X.4): a chosen stretch of a video or recording as pictures. Claude
takes pictures and no video or sound, so this is how it, or an assistant connected over MCP, watches a
video: a wide look first, then the same again on a shorter stretch around what it saw. The operator can run
it from the evidence too. ffmpeg and ffprobe run through the SDK's tool kit; nothing leaves the host.

| Input | Default | Meaning |
|-------|---------|---------|
| `media_sha256` | | a video or recording of the case |
| `start_s`, `end_s` | the whole file | the stretch |
| `frames` | 12 | 0 to 36, spread evenly from the start. 1 gives the frame at the start at full size |
| `sound` | true | draw the sound |
| `clip` | false | save the sound itself as a WAV file |

| File | What it holds |
|------|---------------|
| `src/parse.rs` | The tools' arguments, reading what they print, the moments, the sound levels |
| `src/sheet.rs` | The sheet's layout, times written on it, the axes of the sound picture |
| `src/lib.rs` | The input, the run, the results `FrameSheet`, `SoundPicture` and `SoundClip` |

## How it works

- Each frame is a read of its own that starts at its moment, so a look at an hour of video doesn't decode the
  hour. The time on the sheet is the frame's own, not the moment asked for: the first frame at or after it.
- MPEG streams have no index and a jump lands somewhere near. For them reading starts 15 s early and the
  rest is passed over. With key frames further apart than that, a frame can come late or, near
  the end, not at all ("no frames in this stretch"); its time is still true.
- Both pictures fit `ImageLimits::CLAUDE_STANDARD`, the size `view_image` sends, so nothing is shrunk twice.
- The sound is mixed to one channel at 16 kHz, so tones above 8 kHz aren't shown. Stretches over 30 minutes
  (`max_sound_s`) get no sound picture, because ffmpeg holds all of it in memory.
- `clip` is for a model that hears (AI-018): 16 kHz, one channel, 16 bits, the form `heimdall_core::sound` takes,
  without the file's metadata. `ai_geolocate` asks for it when the case's model takes sound.
- The loudest moments are levels, not guesses at what was heard. The words come from `media_transcribe`.
- A single frame is evidence like a frame of `media_keyframes` (`op` is `keyframe`), so reverse search and
  geolocation take it.
