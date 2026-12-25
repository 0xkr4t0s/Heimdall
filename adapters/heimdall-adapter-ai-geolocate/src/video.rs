//! A video as the subject (GEO-019, 13 §4.9): what a round knows of it, and which pictures it shows.
//!
//! No model takes the file itself, so the investigation opens with two local tool calls instead of a
//! question: `media_watch` for a sheet of frames over the whole video, and `media_transcribe` for the
//! speech. Triage and the rounds see the sheet and the transcript, and open single frames with
//! `media_watch`. A model that hears (AI-018) gets the sound itself in place of the transcript: a second
//! `media_watch` call saves it, and each round gives it as a recording. A clue is read on such a frame, in the transcript, or heard, and keeps where that was:
//! `frame_sha256`, and the moment as `at_s` in its value. The model names pictures and quotes words;
//! code looks up the times.
//!
//! Nothing is kept between rounds: all of this is read back from the trail's tool results.

use std::collections::BTreeSet;

use heimdall_adapter_sdk::context::LlmSound;
use heimdall_adapter_sdk::{AdapterError, RunContext};
use heimdall_geoint_types::{ClueType, GeointState, StepView, ToolBox, ToolRequest, ToolResult, ToolStatus};
use serde_json::{Map, Value, json};

use crate::check::{Clues, Notes};
use crate::pictures::{self, Picture};
use crate::text::one_line;

/// The tool that shows a video, and the one that writes down its speech.
pub const WATCH: &str = "media_watch";
pub const TRANSCRIBE: &str = "media_transcribe";
/// Saves a video's frames by the hundred, where a round opens the ones it wants with [`WATCH`].
pub const KEYFRAMES: &str = "media_keyframes";
/// Frames on the opening sheet.
const OVERVIEW_FRAMES: i64 = 24;
/// The `event` of the opening's trail step.
pub const OVERVIEW: &str = "overview";
/// Where a clue's `value` keeps its moment, in seconds from the start of the video.
pub const AT: &str = "at_s";
/// Set in the `value` of a clue whose quoted words only the model heard.
const HEARD_BY: &str = "heard_by";

/// One frame of the video, opened as evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub sha256: String,
    pub at_s: f64,
    /// Width and height of the evidence item.
    pub size: (u32, u32),
}

/// A picture that shows a stretch of the video.
#[derive(Debug, Clone, PartialEq)]
struct Stretch {
    sha256: String,
    start_s: f64,
    end_s: f64,
    /// How many frames; none: a picture of the sound.
    frames: Option<usize>,
}

/// A saved stretch of the video's sound.
#[derive(Debug, Clone, PartialEq)]
struct Clip {
    sha256: String,
    start_s: f64,
    end_s: f64,
}

/// Something said in the video.
#[derive(Debug, Clone, PartialEq)]
struct Cue {
    at_s: f64,
    text: String,
}

/// What became of the speech.
#[derive(Debug, Clone, PartialEq)]
enum Speech {
    /// Nobody wrote it down.
    Unasked,
    /// There is no transcript, and why.
    None(String),
    Heard {
        call_id: String,
        sha256: String,
        language: String,
        /// The likeliest languages, when the detection was in doubt.
        doubt: Option<String>,
        cues: Vec<Cue>,
    },
}

/// The limits on a recording's transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranscriptLimits {
    /// How much of it a round is given, in characters.
    pub chars: usize,
    /// How often the same recording may be written down.
    pub runs: usize,
}

/// What the tool results say about the subject, a video.
#[derive(Debug, Clone, PartialEq)]
pub struct Video {
    frames: Vec<Frame>,
    stretches: Vec<Stretch>,
    speech: Speech,
    /// The sound the model hears, in the order of the video. Empty for one that can't.
    heard: Vec<(Clip, LlmSound)>,
    /// Seconds of sound a round may give; 0 for a model that can't hear.
    listen_s: f64,
    /// How often the speech was written down, in whatever language.
    transcripts: usize,
}

/// `1:23` or `1:02:03`; tenths only where there are any.
pub fn clock(at_s: f64) -> String {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // not negative, and a video's length
    let tenths = (at_s.max(0.0) * 10.0).round() as u64;
    let (s, rest) = (tenths / 10, tenths % 10);
    let rest = if rest == 0 { String::new() } else { format!(".{rest}") };
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, m, s) => format!("{m}:{s:02}{rest}"),
        (h, m, s) => format!("{h}:{m:02}:{s:02}{rest}"),
    }
}

/// Seconds from `83`, `83.5`, `1:23` or `1:02:03.5`.
pub fn seconds(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.trim().trim_end_matches('s').trim_end().split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut total = 0.0;
    for part in parts {
        let n: f64 = part.trim().parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0)?;
        total = total * 60.0 + n;
    }
    Some(total)
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or("")
}

fn number(map: &Map<String, Value>, key: &str) -> Option<f64> {
    map.get(key).and_then(Value::as_f64)
}

fn size(map: &Map<String, Value>) -> Option<(u32, u32)> {
    let side = |key: &str| map.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    Some((side("width")?, side("height")?)).filter(|(w, h)| *w > 0 && *h > 0)
}

/// The results of the finished calls of `tool`.
fn payloads<'a>(
    results: &'a [ToolResult],
    tool: &'static str,
) -> impl Iterator<Item = (&'a ToolResult, &'a Map<String, Value>)> {
    let done = results.iter().filter(move |r| r.tool == tool && r.status == ToolStatus::Succeeded);
    done.flat_map(|r| r.results.iter().filter_map(move |p| Some((r, p.get("payload")?.as_object()?))))
}

/// Whether a call asked for one frame, which `media_watch` saves whole and not as a sheet.
fn one_frame(call: &ToolResult) -> bool {
    call.input.get("frames").and_then(Value::as_f64) == Some(1.0)
}

/// Every frame of `video` a tool has saved, in the order they were opened. None for a picture.
pub fn frames(results: &[ToolResult], video: &str) -> Vec<Frame> {
    let mut out: Vec<Frame> = Vec::new();
    let watched = payloads(results, WATCH)
        .filter(|(call, p)| one_frame(call) && text(p, "media_sha256") == video)
        .filter_map(|(_, p)| {
            let at_s = p.get("times_s")?.as_array()?.first()?.as_f64()?;
            Some(Frame { sha256: text(p, "sheet_sha256").to_owned(), at_s, size: size(p)? })
        });
    let saved = payloads(results, KEYFRAMES).filter(|(_, p)| text(p, "video_sha256") == video).filter_map(
        |(_, p)| {
            Some(Frame {
                sha256: text(p, "sha256").to_owned(),
                at_s: number(p, "timestamp_s")?,
                size: size(p)?,
            })
        },
    );
    for frame in watched.chain(saved) {
        if !frame.sha256.is_empty() && !out.iter().any(|f| f.sha256 == frame.sha256) {
            out.push(frame);
        }
    }
    out
}

fn stretches(results: &[ToolResult], video: &str) -> Vec<Stretch> {
    let of = |(call, p): (&ToolResult, &Map<String, Value>)| {
        if text(p, "media_sha256") != video {
            return None;
        }
        let (sha256, frames) = match (text(p, "sheet_sha256"), text(p, "picture_sha256")) {
            ("", "") => return None,
            ("", sound) => (sound, None),
            (_, _) if one_frame(call) => return None,
            (sheet, _) => (sheet, Some(p.get("times_s")?.as_array()?.len())),
        };
        let (start_s, end_s) = (number(p, "start_s")?, number(p, "end_s")?);
        Some(Stretch { sha256: sha256.to_owned(), start_s, end_s, frames })
    };
    payloads(results, WATCH).filter_map(of).collect()
}

/// The sound saved from `video`, newest first.
fn clips(results: &[ToolResult], video: &str) -> Vec<Clip> {
    let of = |(_, p): (&ToolResult, &Map<String, Value>)| {
        let sha256 = text(p, "clip_sha256").to_owned();
        let ours = !sha256.is_empty() && text(p, "media_sha256") == video;
        ours.then_some(Clip { sha256, start_s: number(p, "start_s")?, end_s: number(p, "end_s")? })
    };
    let mut out: Vec<Clip> = Vec::new();
    for clip in payloads(results, WATCH).filter_map(of).collect::<Vec<_>>().into_iter().rev() {
        if !out.iter().any(|c| c.sha256 == clip.sha256) {
            out.push(clip);
        }
    }
    out
}

/// The recordings a round gives a model that hears `listen_s` seconds: the newest that fit.
async fn listen(
    ctx: &dyn RunContext,
    results: &[ToolResult],
    video: &str,
    listen_s: f64,
) -> Result<Vec<(Clip, LlmSound)>, AdapterError> {
    let (mut out, mut left) = (Vec::new(), listen_s);
    for clip in clips(results, video) {
        let long = clip.end_s - clip.start_s;
        // The opening asks for exactly what a round may give, so that much has to fit.
        if long > left + 0.01 {
            continue;
        }
        let Some(item) = ctx.read_evidence(&clip.sha256).await? else { continue };
        let Ok(data) = tokio::fs::read(&item.path).await else { continue };
        left -= long;
        out.push((clip.clone(), LlmSound { label: pictures::label(&clip.sha256, video), data }));
    }
    out.sort_by(|(a, _), (b, _)| a.start_s.total_cmp(&b.start_s));
    Ok(out)
}

/// Whether this is the opening's call for the sheet of the whole video.
fn is_overview(call: &ToolResult, video: &str) -> bool {
    call.tool == WATCH
        && text(&call.input, "media_sha256") == video
        && call.input.get("end_s").is_none_or(Value::is_null)
        && call.input.get("start_s").and_then(Value::as_f64).unwrap_or(0.0) == 0.0
        && call.input.get("frames").and_then(Value::as_i64) == Some(OVERVIEW_FRAMES)
}

/// The cues of a WebVTT file as `media_transcribe` writes it.
fn cues(vtt: &str) -> Vec<Cue> {
    let mut out: Vec<Cue> = Vec::new();
    let mut open = false;
    for line in vtt.lines().map(str::trim) {
        if let Some((start, _)) = line.split_once("-->") {
            open = seconds(start).is_some();
            out.extend(seconds(start).map(|at_s| Cue { at_s, text: String::new() }));
        } else if line.is_empty() {
            open = false;
        } else if let Some(cue) = out.last_mut().filter(|_| open) {
            if !cue.text.is_empty() {
                cue.text.push(' ');
            }
            cue.text.push_str(line);
        }
    }
    out.retain(|c| !c.text.is_empty());
    out
}

/// Whether a call's input is about the recording `media`.
pub fn is_of(input: &Map<String, Value>, media: &str) -> bool {
    text(input, "media_sha256") == media
}

/// How often `media` was written down: a run in another language or a translation counts, a failed one
/// doesn't.
pub fn transcripts(results: &[ToolResult], media: &str) -> usize {
    let done = |r: &&ToolResult| r.tool == TRANSCRIBE && r.status == ToolStatus::Succeeded;
    results.iter().filter(done).filter(|r| is_of(&r.input, media)).count()
}

/// The spoken language, from the result or else from the run's summary (`12 segments of speech (pl)`):
/// a long transcript's result reaches the trail cut.
fn language(call: &ToolResult) -> String {
    let said = call.results.iter().filter_map(|r| r.get("payload")?.get("language")?.as_str()).next();
    let summed = || Some(call.summary.strip_suffix(')')?.rsplit_once('(')?.1);
    said.or_else(summed).unwrap_or("unknown").to_owned()
}

/// `mr 22%, bn 13%`, when the detected language was in doubt (AI-019).
fn doubt(call: &ToolResult) -> Option<String> {
    let likely = call.results.iter().find_map(|r| r.get("payload")?.get("likely_languages")?.as_array())?;
    let shares: Vec<String> = likely
        .iter()
        .filter_map(|l| {
            let share = l.get("probability")?.as_f64()?;
            Some(format!("{} {:.0}%", one_line(l.get("language")?.as_str()?, 8), share * 100.0))
        })
        .collect();
    (!shares.is_empty()).then(|| shares.join(", "))
}

async fn speech(ctx: &dyn RunContext, results: &[ToolResult], video: &str) -> Result<Speech, AdapterError> {
    let ours = |r: &&ToolResult| {
        r.tool == TRANSCRIBE && is_of(&r.input, video) && text(&r.input, "task") != "translate"
    };
    let mut why = None;
    for call in results.iter().rev().filter(ours) {
        if call.status != ToolStatus::Succeeded {
            why.get_or_insert_with(|| {
                format!("it couldn't be written down: {}", one_line(&call.detail, 200))
            });
            continue;
        }
        let Some(file) = call.evidence.iter().find(|e| e.mime == "text/vtt") else {
            return Ok(Speech::None(one_line(&call.summary, 200)));
        };
        let read = match ctx.read_evidence(&file.sha256).await? {
            Some(item) => tokio::fs::read(&item.path).await.ok(),
            None => None,
        };
        let Some(raw) = read else {
            why.get_or_insert_with(|| "the transcript's file can't be read".to_owned());
            continue;
        };
        return Ok(Speech::Heard {
            call_id: call.call_id.clone(),
            sha256: file.sha256.clone(),
            language: language(call),
            doubt: doubt(call),
            cues: cues(&String::from_utf8_lossy(&raw)),
        });
    }
    Ok(why.map_or(Speech::Unasked, Speech::None))
}

/// Text as it is compared when words are looked up: letters and digits only, and where words begin and
/// end in it.
#[derive(Default)]
struct Bare {
    text: String,
    edges: BTreeSet<usize>,
}

impl Bare {
    fn push(&mut self, text: &str) {
        self.edges.insert(self.text.len());
        for c in text.to_lowercase().chars() {
            if c.is_alphanumeric() {
                self.text.push(c);
            } else {
                self.edges.insert(self.text.len());
            }
        }
        self.edges.insert(self.text.len());
    }

    /// Whether `quote` stands at `at` as whole words: "Nice" isn't said in "then I certainly".
    fn has(&self, at: usize, quote: &str) -> bool {
        let whole = |edge: usize, c: Option<char>| self.edges.contains(&edge) || c.is_some_and(runs_on);
        self.text[at..].starts_with(quote)
            && whole(at, quote.chars().next())
            && whole(at + quote.len(), quote.chars().next_back())
    }
}

/// Whether a script puts no space between words, or joins endings to a name (Korean).
fn runs_on(c: char) -> bool {
    matches!(c,
        '\u{0e00}'..='\u{0eff}' // Thai, Lao
        | '\u{1000}'..='\u{109f}' // Burmese
        | '\u{1780}'..='\u{17ff}' // Khmer
        | '\u{3040}'..='\u{30ff}' // kana
        | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}' // Han
        | '\u{ac00}'..='\u{d7af}' // Hangul
    )
}

/// When `quote` begins to be said. It may run over several cues.
fn said_at(cues: &[Cue], quote: &str) -> Option<f64> {
    let mut wanted = Bare::default();
    wanted.push(quote);
    if wanted.text.is_empty() {
        return None;
    }
    let (mut all, mut starts) = (Bare::default(), Vec::new());
    for cue in cues {
        starts.push((all.text.len(), cue.at_s));
        all.push(&cue.text);
    }
    let at = all.text.char_indices().map(|(i, _)| i).find(|i| all.has(*i, &wanted.text))?;
    starts.iter().rev().find(|(start, _)| *start <= at).map(|(_, at_s)| *at_s)
}

/// The frames that clues the operator hasn't rejected were read on, the one with the most clues first.
fn cited(state: &GeointState) -> Vec<&str> {
    let mut out: Vec<(&str, usize)> = Vec::new();
    for frame in
        state.clues.iter().filter(|c| c.status != "rejected").filter_map(|c| c.frame_sha256.as_deref())
    {
        match out.iter_mut().find(|(sha, _)| *sha == frame) {
            Some((_, n)) => *n += 1,
            None => out.push((frame, 1)),
        }
    }
    out.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    out.into_iter().map(|(sha, _)| sha).collect()
}

/// The frame most clues were read on: what stands for the video where a single picture is wanted.
pub fn main_frame(state: &GeointState) -> Option<&str> {
    cited(state).into_iter().next()
}

impl Video {
    /// Reads what the results say, for a model that hears `listen_s` seconds in one question.
    /// `None` before the sheet of the whole video is there.
    pub async fn read(
        ctx: &dyn RunContext,
        video: &str,
        results: &[ToolResult],
        listen_s: f64,
    ) -> Result<Option<Self>, AdapterError> {
        let whole = results.iter().rfind(|r| r.status == ToolStatus::Succeeded && is_overview(r, video));
        let Some(first) = whole
            .and_then(|r| stretches(std::slice::from_ref(r), video).into_iter().find(|s| s.frames.is_some()))
        else {
            return Ok(None);
        };
        let mut all = stretches(results, video);
        all.retain(|s| s.sha256 != first.sha256);
        all.insert(0, first);
        Ok(Some(Self {
            frames: frames(results, video),
            stretches: all,
            speech: speech(ctx, results, video).await?,
            heard: listen(ctx, results, video, listen_s).await?,
            listen_s,
            transcripts: transcripts(results, video),
        }))
    }

    fn overview(&self) -> &Stretch {
        &self.stretches[0]
    }

    /// The recordings to send along.
    pub fn sounds(&self) -> Vec<LlmSound> {
        self.heard.iter().map(|(_, sound)| sound.clone()).collect()
    }

    /// The recording that has the moment `at_s`.
    fn heard_at(&self, at_s: f64) -> Option<&Clip> {
        self.heard.iter().map(|(clip, _)| clip).find(|c| (c.start_s..=c.end_s).contains(&at_s))
    }

    /// The call whose answer the briefing gives as the transcript.
    pub fn transcript_call(&self) -> Option<&str> {
        match &self.speech {
            Speech::Heard { call_id, .. } => Some(call_id),
            _ => None,
        }
    }

    /// The pictures a round shows, at most `max`: the sheet of the whole video, then the newest ones of
    /// `fresh`, then frames opened earlier, those with clues first.
    pub async fn gather(
        &self,
        ctx: &dyn RunContext,
        state: &GeointState,
        fresh: &[ToolResult],
        results: &[ToolResult],
        max: usize,
    ) -> Result<Vec<Picture>, AdapterError> {
        let new = pictures::newest(fresh);
        let old = cited(state).into_iter().chain(self.frames.iter().rev().map(|f| f.sha256.as_str()));
        self.load(ctx, state, new.into_iter().chain(old), results, max).await
    }

    /// The pictures for the challenge: the sheet, the frames the clues rest on, and what the tools
    /// fetched to compare them with.
    pub async fn gather_for_challenge(
        &self,
        ctx: &dyn RunContext,
        state: &GeointState,
        results: &[ToolResult],
        max: usize,
    ) -> Result<Vec<Picture>, AdapterError> {
        let frames = cited(state);
        let (first, rest) = frames.split_at(frames.len().min(max / 2));
        let new = pictures::newest(results);
        self.load(ctx, state, first.iter().copied().chain(new).chain(rest.iter().copied()), results, max)
            .await
    }

    async fn load(
        &self,
        ctx: &dyn RunContext,
        state: &GeointState,
        wanted: impl Iterator<Item = &str>,
        results: &[ToolResult],
        max: usize,
    ) -> Result<Vec<Picture>, AdapterError> {
        let video = state.investigation.subject_sha256.as_str();
        pictures::load_all(ctx, &self.overview().sha256, wanted, video, results, max).await
    }

    fn what(&self, picture: &Picture) -> Option<String> {
        if let Some(frame) = &picture.frame {
            let part = if picture.cut.is_some() { "a part of the frame" } else { "the frame" };
            return Some(format!("{part} at {}", clock(frame.at_s)));
        }
        let s = self.stretches.iter().find(|s| s.sha256 == picture.sha256)?;
        let span = format!("from {} to {}", clock(s.start_s), clock(s.end_s));
        Some(match s.frames {
            Some(n) => format!("a sheet of {n} frames {span}, the time written on each"),
            None => format!("the sound {span} as a picture, time from left to right, pitch upwards"),
        })
    }

    /// What the briefing says about the video: its length, the pictures shown, the transcript.
    pub fn about(&self, shown: &[Picture], limits: TranscriptLimits) -> String {
        let mut out = vec![format!(
            "The subject is a video, {} long (label {:?} in a tool input).",
            clock(self.overview().end_s),
            pictures::SUBJECT
        )];
        for p in shown {
            if let Some(what) = self.what(p) {
                out.push(format!(
                    "Picture {:?}: {what}; {} x {} pixels as shown.",
                    p.label, p.shown.0, p.shown.1
                ));
            }
        }
        for (clip, sound) in &self.heard {
            out.push(format!(
                "Recording {:?}: the video's own sound from {} to {}. Its second 0 is {} of the video.",
                sound.label,
                clock(clip.start_s),
                clock(clip.end_s),
                clock(clip.start_s)
            ));
        }
        if self.listen_s > 0.0 && self.overview().end_s > self.listen_s {
            out.push(format!(
                "You are given at most {} of sound a round, the newest recordings that fit whole; a longer \
                 stretch is left out.",
                clock(self.listen_s)
            ));
        }
        match &self.speech {
            Speech::Unasked if !self.heard.is_empty() => {}
            Speech::Unasked => out.push("Speech: not written down.".to_owned()),
            Speech::None(why) => out.push(format!("Speech: {why}.")),
            Speech::Heard { language, doubt, cues, .. } => {
                if let Some(likely) = doubt {
                    out.push(format!(
                        "The language of the speech is in doubt ({likely}), and with a wrong one the words \
                         below are wrong too. When signs or the place show the language, run \
                         media_transcribe again with its code as \"language\"."
                    ));
                }
                out.push(format!("Transcript (language as detected: {language}):"));
                let mut left = limits.chars;
                for (i, cue) in cues.iter().enumerate() {
                    let line = format!("[{}] {}", clock(cue.at_s), one_line(&cue.text, 1000));
                    let n = line.chars().count();
                    if n > left {
                        out.push(format!("(cut: {} more lines from {} on)", cues.len() - i, clock(cue.at_s)));
                        break;
                    }
                    left -= n;
                    out.push(line);
                }
            }
        }
        if self.transcripts > 0 {
            let more = if self.transcripts < limits.runs {
                "Another language or a translation counts too, and rarely makes unclear speech clear: \
                 ask only when you can name the language."
            } else {
                "A further call on it is dropped; use the calls left to check places."
            };
            out.push(format!(
                "media_transcribe has run on this recording {} of at most {} times. {more}",
                self.transcripts, limits.runs
            ));
        }
        out.join("\n")
    }

    /// Gives each clue its moment, and drops one that quotes words nobody said.
    ///
    /// A clue read on a frame already has it. One from the speech has `quote` in its reading, and its
    /// moment is where the transcript has those words, or `time` in a recording the model heard: there the
    /// words are the model's own, and `heard_by` says so. For the rest the model may give `time`.
    pub fn place(&self, given: Clues, notes: &mut Notes) -> Clues {
        let mut out = Clues { known: given.known, ..Clues::default() };
        for (mut clue, name) in given.add.into_iter().zip(given.names) {
            let time = clue.value.remove("time");
            let quote =
                clue.value.get("quote").and_then(Value::as_str).filter(|_| clue.clue_type == ClueType::Audio);
            if let Some(quote) = quote {
                let written = match &self.speech {
                    Speech::Heard { sha256, cues, .. } => said_at(cues, quote).map(|at_s| (at_s, sha256)),
                    _ => None,
                };
                let by_ear = time.as_ref().and_then(Value::as_str).and_then(seconds);
                let by_ear = by_ear.and_then(|at_s| Some((at_s, &self.heard_at(at_s)?.sha256)));
                let Some((at_s, sha256)) = written.or(by_ear) else {
                    let why = match (&self.speech, self.heard.is_empty()) {
                        (_, false) => "its words aren't in a transcript, and its time is in no recording",
                        (Speech::Heard { .. }, true) => "the transcript doesn't have the quoted words",
                        (_, true) => "it quotes speech, and there is no transcript",
                    };
                    notes.drop("clue", &clue.summary, why);
                    continue;
                };
                let sha256 = sha256.clone();
                if written.is_none() {
                    clue.value.insert(HEARD_BY.to_owned(), json!("the AI, not checked against a transcript"));
                }
                clue.value.insert(AT.to_owned(), json!(at_s));
                clue.evidence_sha256 = Some(sha256);
            } else if let Some(time) = time.filter(|_| !clue.value.contains_key(AT)) {
                let within = |at_s: &f64| *at_s <= self.overview().end_s;
                match time.as_str().and_then(seconds).filter(within) {
                    Some(at_s) => {
                        clue.value.insert(AT.to_owned(), json!(at_s));
                        if clue.clue_type == ClueType::Audio && clue.evidence_sha256.is_none() {
                            clue.evidence_sha256 = self.heard_at(at_s).map(|c| c.sha256.clone());
                        }
                    }
                    None => notes.drop(
                        "time",
                        &time.to_string(),
                        "not a moment of the video; clue kept without it",
                    ),
                }
            }
            out.add.push(clue);
            out.names.push(name);
        }
        out
    }
}

/// The calls the investigation opens with, or why it can't. `steps` and `results` are the trail's. A model
/// that hears `listen_s` seconds gets the sound, any other the words (AI-018).
pub fn opening(
    video: &str,
    round: i64,
    toolbox: &ToolBox,
    steps: &[StepView],
    results: &[ToolResult],
    listen_s: f64,
) -> Result<Vec<ToolRequest>, AdapterError> {
    // The round before asked and got no sheet. Asking again at once would end the same way; when the
    // operator resumes later, it is asked again.
    let asked = steps.iter().any(|s| is_opening(s, round - 1));
    let failed = results.iter().rev().find(|r| is_overview(r, video)).filter(|r| {
        asked && matches!(r.status, ToolStatus::Failed | ToolStatus::Refused | ToolStatus::Succeeded)
    });
    if let Some(call) = failed {
        let why = if call.detail.is_empty() { &call.summary } else { &call.detail };
        return Err(AdapterError::invalid_input(format!(
            "the video's frames couldn't be read: {}",
            one_line(why, 300)
        )));
    }
    let offered = |tool: &str| toolbox.tools.iter().any(|t| t.tool == tool);
    if !offered(WATCH) {
        return Err(AdapterError::not_configured(
            "geolocating a video needs the tool media_watch, which is off or not installed",
        ));
    }
    if toolbox.rounds_left <= 0 || toolbox.tool_calls_left <= 0 {
        return Err(AdapterError::invalid_input(
            "a video needs a round and a tool call to be looked at first: raise the budget",
        ));
    }
    let call = |tool: &str, input: Value, reason: &str| ToolRequest {
        tool: tool.to_owned(),
        input: input.as_object().cloned().unwrap_or_default(),
        reason: reason.to_owned(),
    };
    let mut calls = vec![call(
        WATCH,
        json!({"media_sha256": video, "frames": OVERVIEW_FRAMES, "sound": false}),
        "See the whole video at a glance",
    )];
    if listen_s > 0.0 {
        if clips(results, video).is_empty() && toolbox.tool_calls_left > 1 {
            calls.push(call(
                WATCH,
                json!({"media_sha256": video, "end_s": listen_s, "frames": 0, "sound": false, "clip": true}),
                "Listen to the video",
            ));
        }
        return Ok(calls);
    }
    let heard = results.iter().any(|r| {
        r.tool == TRANSCRIBE && r.status == ToolStatus::Succeeded && text(&r.input, "media_sha256") == video
    });
    if offered(TRANSCRIBE) && !heard && toolbox.tool_calls_left > 1 {
        calls.push(call(
            TRANSCRIBE,
            json!({"media_sha256": video}),
            "Hear which language is spoken and which places are named",
        ));
    }
    Ok(calls)
}

/// Whether the step is the opening of `round`.
pub fn is_opening(step: &StepView, round: i64) -> bool {
    step.kind == "runtime"
        && step.payload.get("event").and_then(Value::as_str) == Some(OVERVIEW)
        && step.payload.get("round").and_then(Value::as_i64) == Some(round)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo019_times_read_both_ways() {
        for (given, at) in [("83", 83.0), ("1:23", 83.0), ("1:02:03.5", 3723.5), (" 4.5 s", 4.5)] {
            assert_eq!(seconds(given), Some(at), "{given}");
        }
        for bad in ["", "-1", "1:-2", "a:b", "1:2:3:4", "inf", "NaN"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
        assert_eq!([clock(83.0), clock(3723.54), clock(59.97)], ["1:23", "1:02:03.5", "1:00"]);
    }

    #[test]
    fn geo019_a_quote_is_found_where_it_begins() {
        let cues = cues(
            "WEBVTT\n\n00:00:01.500 --> 00:00:03.000\nWitamy na dworcu\n\n\
             00:00:03.000 --> 00:00:05.000\nOpole Główne,\ntor drugi.\n",
        );
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[1].text, "Opole Główne, tor drugi.");
        assert_eq!(said_at(&cues, "opole główne"), Some(3.0));
        // Over the end of one cue and the start of the next.
        assert_eq!(said_at(&cues, "na dworcu Opole"), Some(1.5));
        assert_eq!(said_at(&cues, "Wrocław"), None);
        assert_eq!(said_at(&cues, "..."), None);
    }

    #[test]
    fn geo019_a_quote_is_whole_words() {
        let said =
            |text: &str, quote: &str| said_at(&[Cue { at_s: 1.0, text: text.to_owned() }], quote).is_some();
        for (text, quote) in [("Then I certainly left", "Nice"), ("Metropole", "Opole"), ("Romeo", "Rome")] {
            assert!(!said(text, quote), "{quote} in {text}");
        }
        // The first place it stands in isn't a word of its own, the second is.
        for (text, quote) in [
            ("Then I certainly liked Nice.", "nice"),
            ("in Baden-Baden", "Baden Baden"),
            ("L'Aquila", "Aquila"),
            ("我们在东京车站", "东京"),
            ("서울에서 왔어요", "서울"),
        ] {
            assert!(said(text, quote), "{quote} in {text}");
        }
    }
}
