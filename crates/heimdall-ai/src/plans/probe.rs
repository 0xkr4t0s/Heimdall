//! Temporary: asks a provider for things its documentation says it doesn't take, and shows what it
//! answers. Everything sent is made up. Removed before this branch is reviewed.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};

use super::PlanProvider;
use super::provider::USER_AGENT;
use crate::reply::Events;
use crate::types::AiError;

const SPEECH: &[u8] = include_bytes!("probe/speech.wav");
const CLIP: &[u8] = include_bytes!("probe/clip.mp4");
const FRAMES: [&[u8]; 6] = [
    include_bytes!("probe/f0.jpg"),
    include_bytes!("probe/f1.jpg"),
    include_bytes!("probe/f2.jpg"),
    include_bytes!("probe/f3.jpg"),
    include_bytes!("probe/f4.jpg"),
    include_bytes!("probe/f5.jpg"),
];
const HEADER: usize = 44;
const RATE: f64 = 16_000.0;

/// The seconds from `start` to `end` of the speech, as a WAV file.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn cut(start: f64, end: f64) -> Vec<u8> {
    let samples = &SPEECH[HEADER..];
    let at = |s: f64| ((s.max(0.0) * RATE) as usize * 2).min(samples.len());
    let part = &samples[at(start)..at(end.max(start + 0.1))];
    let size = u32::try_from(part.len()).unwrap_or(0);
    let mut out = SPEECH[..HEADER].to_vec();
    out[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    out[40..44].copy_from_slice(&size.to_le_bytes());
    out.extend_from_slice(part);
    out
}

/// What the app answers to the model's calls about the clip.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn answer(call: &Value) -> Option<Value> {
    let id = &call["call_id"];
    match call["type"].as_str()? {
        "video_metadata_call" => Some(json!({
            "type": "video_metadata_call_output", "execution": "client", "call_id": id,
            "output": {"duration_seconds": 6, "width": 640, "height": 360, "source_fps": 10, "has_audio": true},
        })),
        "video_read_call" => {
            let start = call["start_seconds"].as_f64().unwrap_or(0.0);
            let end = call["end_seconds"].as_f64().unwrap_or(6.0).min(6.0);
            let wants = |what: &str| {
                call["modalities"].as_array().is_none_or(|m| m.iter().any(|m| m.as_str() == Some(what)))
            };
            let mut output = json!({});
            if wants("frames") {
                let step = 1.0 / call["frames"]["fps"].as_f64().unwrap_or(1.0).clamp(0.1, 10.0);
                let (mut at, mut frames) = (start, Vec::new());
                while at < end {
                    let data = B64.encode(FRAMES[(at as usize).min(5)]);
                    frames.push(json!({
                        "timestamp_seconds": at, "image_url": format!("data:image/jpeg;base64,{data}"),
                    }));
                    at += step;
                }
                output["frames"] = json!(frames);
            }
            if wants("audio") {
                let data = format!("data:audio/wav;base64,{}", B64.encode(cut(start, end)));
                output["audio"] = json!({"start_seconds": start, "audio_url": data});
            }
            Some(json!({
                "type": "video_read_call_output", "execution": "client", "call_id": id,
                "status": "completed", "output": output,
            }))
        }
        _ => None,
    }
}

impl PlanProvider {
    /// The status and the body, or the last event of a stream.
    async fn raw(&self, path: &str, kind: &str, body: Vec<u8>) -> Result<(u16, Value), AiError> {
        let credential = self.credential(None).await?;
        let response = self
            .client
            .post(format!("{}/{path}", self.base_url))
            .header("content-type", kind)
            .header("user-agent", USER_AGENT)
            .bearer_auth(credential.expose())
            .body(body)
            .send()
            .await
            .map_err(|e| self.transport(&e))?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await.map_err(|e| self.transport(&e))?;
        if let Ok(value) = serde_json::from_slice(&bytes) {
            return Ok((status, value));
        }
        let (mut last, mut items) = (Value::Null, Vec::new());
        for event in Events::default().push(&bytes) {
            let Ok(event) = serde_json::from_str::<Value>(&event) else { continue };
            match event["type"].as_str().unwrap_or("") {
                "response.output_item.done" => items.push(event["item"].clone()),
                "response.completed" | "response.failed" | "response.incomplete" | "error" => last = event,
                _ => {}
            }
        }
        if last.is_null() {
            let start: String = String::from_utf8_lossy(&bytes).chars().take(400).collect();
            last = json!({"not_understood": start});
        }
        last["items"] = json!(items);
        Ok((status, last))
    }

    async fn asked(&self, input: &[Value], tools: Value) -> Result<(u16, Value), AiError> {
        let mut body = json!({
            "model": self.config.model, "input": input, "store": false, "stream": true,
            "reasoning": {"effort": "low"}, "include": ["reasoning.encrypted_content"],
        });
        if !tools.is_null() {
            body["tools"] = tools;
        }
        self.raw("responses", "application/json", body.to_string().into_bytes()).await
    }

    /// One line a step.
    pub async fn probe(&self) -> Vec<String> {
        let mut said = Vec::new();
        let question = "Which word and which number are spoken? Reply with only those, or say what you got instead.";
        let user = |content: Value| vec![json!({"type": "message", "role": "user", "content": content})];

        let text = user(json!([{"type": "input_text", "text": "Reply with the word heimdall."}]));
        said.push(line("text only", &self.asked(&text, Value::Null).await));

        let sound = B64.encode(SPEECH);
        let forms = [
            ("sound, audio_url", json!({"type": "input_audio", "audio_url": format!("data:audio/wav;base64,{sound}")})),
            ("sound, input_audio", json!({"type": "input_audio", "input_audio": {"data": sound, "format": "wav"}})),
        ];
        for (name, part) in forms {
            let input = user(json!([part, {"type": "input_text", "text": question}]));
            said.push(line(name, &self.asked(&input, Value::Null).await));
        }

        let tools = json!([{"type": "video_read", "execution": "client"}]);
        let ask = "Watch and listen to this 6 second video. List the colours shown, in order, and the word and \
                   number that are spoken.";
        let mut input = user(json!([
            {"type": "input_video_reference", "execution": "client", "video_id": "clip"},
            {"type": "input_text", "text": ask},
        ]));
        for step in 1..=6 {
            let got = self.asked(&input, tools.clone()).await;
            said.push(line(&format!("video by video_read in the app, step {step}"), &got));
            let Ok((200, reply)) = got else { break };
            let items = reply["items"].as_array().cloned().unwrap_or_default();
            let answers: Vec<Value> = items.iter().filter_map(answer).collect();
            if answers.is_empty() {
                break;
            }
            input.extend(items);
            input.extend(answers);
        }

        let edge = "heimdall-probe-boundary";
        let mut form = format!(
            "--{edge}\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nuser_data\r\n--{edge}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"clip.mp4\"\r\nContent-Type: video/mp4\r\n\r\n"
        )
        .into_bytes();
        form.extend_from_slice(CLIP);
        form.extend_from_slice(format!("\r\n--{edge}--\r\n").as_bytes());
        let got = self.raw("files", &format!("multipart/form-data; boundary={edge}"), form).await;
        said.push(line("video as an uploaded file", &got));
        if let Ok((200, file)) = &got {
            let input = user(json!([
                {"type": "input_video_reference", "execution": "server", "file_id": file["id"]},
                {"type": "input_text", "text": ask},
            ]));
            let tools = json!([{"type": "video_read", "execution": "server"}]);
            said.push(line("video read by OpenAI", &self.asked(&input, tools).await));
        }
        // The provider's words could repeat what was sent.
        let secret = |line: &String| self.config.secrets.iter().any(|s| line.contains(s.as_str()));
        said.into_iter().map(|l| if secret(&l) { "(left out: it holds a secret)".to_owned() } else { l }).collect()
    }
}

/// What came back, without the long data.
fn line(name: &str, got: &Result<(u16, Value), AiError>) -> String {
    let (status, reply) = match got {
        Ok(got) => got,
        Err(e) => return format!("{name}: no answer: {}", e.message),
    };
    let reply_error = [&reply["error"], &reply["response"]["error"], &reply["detail"], &reply["not_understood"]];
    let error = reply_error.into_iter().find(|e| !e.is_null());
    let mut out = format!("{name}: HTTP {status}, {}", reply["type"].as_str().unwrap_or("no event"));
    if let Some(error) = error {
        out.push_str(&format!(", error {error}"));
    }
    if reply["type"] == "error" {
        out.push_str(&format!(", {} {}", reply["code"], reply["message"]));
    }
    for item in reply["items"].as_array().into_iter().flatten() {
        match item["type"].as_str().unwrap_or("") {
            "message" => out.push_str(&format!(", says {}", item["content"][0]["text"])),
            "reasoning" => {}
            kind => out.push_str(&format!(", {kind} {} to {} {}", item["start_seconds"], item["end_seconds"], item["modalities"])),
        }
    }
    let usage = &reply["response"]["usage"];
    if !usage.is_null() {
        out.push_str(&format!(", {} tokens in ({})", usage["input_tokens"], usage["input_tokens_details"]));
    }
    out.chars().take(1500).collect()
}
