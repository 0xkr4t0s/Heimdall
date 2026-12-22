//! Which channel to read, from any address or name an operator would paste.

use heimdall_adapter_sdk::pystr::strip;
use heimdall_adapter_sdk::{AdapterInput, InputError, check_public_url};
use serde_json::{Value, json};
use url::Url;

const MAX_CHARS: usize = 2000;

/// Sites that show a channel's posts only to someone who is signed in.
const NEEDS_ACCOUNT: &[(&str, &str)] = &[
    ("facebook.com", "Facebook"),
    ("instagram.com", "Instagram"),
    ("linkedin.com", "LinkedIn"),
    ("threads.com", "Threads"),
    ("threads.net", "Threads"),
    ("tiktok.com", "TikTok"),
    ("twitter.com", "X"),
    ("x.com", "X"),
];

/// How a channel is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Telegram's web preview of the public channel of this name.
    Telegram(String),
    /// An RSS or Atom feed, or a page that names one.
    Feed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInput {
    /// The channel's own address, the same however it was given. It identifies the channel.
    pub channel: String,
    pub source: Source,
    /// Save the photos and videos of the posts too.
    pub save_media: bool,
}

fn is_telegram_name(name: &str) -> bool {
    (4..=32).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn telegram(name: &str) -> (String, Source) {
    let name = name.to_ascii_lowercase();
    (format!("https://t.me/{name}"), Source::Telegram(name))
}

fn is_site(host: &str, site: &str) -> bool {
    host == site || host.strip_suffix(site).is_some_and(|sub| sub.ends_with('.'))
}

/// The channel's address and how to read it, or why it can't be read.
fn read(text: &str) -> Result<(String, Source), String> {
    let text = strip(text);
    if text.is_empty() {
        return Err("Field required".to_owned());
    }
    if text.chars().count() > MAX_CHARS {
        return Err(format!("String should have at most {MAX_CHARS} characters"));
    }
    if let Some(name) = text.strip_prefix('@') {
        return if is_telegram_name(name) {
            Ok(telegram(name))
        } else {
            Err("give a Telegram channel as @name, or the address of a channel or feed".to_owned())
        };
    }
    let full = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let url = Url::parse(&full).map_err(|_| "give the address of a channel or feed, or @name".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("URL scheme should be 'http' or 'https'".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("an address with a name or password in it isn't stored".to_owned());
    }
    check_public_url(url.as_str()).map_err(|e| e.message)?;
    let host = url.host_str().unwrap_or_default().trim_end_matches('.').to_ascii_lowercase();
    let path: Vec<&str> =
        url.path_segments().map(|p| p.filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    if ["t.me", "telegram.me", "telegram.dog"].iter().any(|site| is_site(&host, site)) {
        let name = match path.as_slice() {
            ["s", name, ..] | [name, ..] if is_telegram_name(name) && *name != "joinchat" => name,
            _ => {
                return Err(
                    "a private Telegram channel can't be followed; give a public one, t.me/name".to_owned()
                );
            }
        };
        return Ok(telegram(name));
    }
    if let Some((_, name)) = NEEDS_ACCOUNT.iter().find(|(site, _)| is_site(&host, site)) {
        return Err(format!(
            "{name} shows posts only to people who are signed in; follow the channel somewhere else, such as Telegram, YouTube or a web feed"
        ));
    }
    if is_site(&host, "youtube.com")
        && let ["channel", id, ..] = path.as_slice()
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Ok((
            format!("https://www.youtube.com/channel/{id}"),
            Source::Feed(format!("https://www.youtube.com/feeds/videos.xml?channel_id={id}")),
        ));
    }
    let mut url = url;
    url.set_fragment(None);
    Ok((url.to_string(), Source::Feed(url.to_string())))
}

impl AdapterInput for ChannelInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(Vec::new(), "Input should be an object")]);
        };
        let mut errors = Vec::new();
        let channel = match object.get("channel") {
            None | Some(Value::Null) => Err("Field required".to_owned()),
            Some(Value::String(text)) => read(text),
            Some(_) => Err("Input should be a valid string".to_owned()),
        }
        .map_err(|msg| errors.push(InputError::at("channel", msg)))
        .ok();
        let save_media = match object.get("save_media") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                errors.push(InputError::at("save_media", "Input should be a valid boolean"));
                true
            }
        };
        match channel {
            Some((channel, source)) if errors.is_empty() => Ok(Self { channel, source, save_media }),
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"channel": self.channel, "save_media": self.save_media}))
    }

    fn json_schema() -> Value {
        json!({
            "title": "ChannelInput",
            "type": "object",
            "properties": {
                "channel": {
                    "type": "string", "title": "Channel",
                    "description": "A public channel's address: t.me/name or @name on Telegram, a YouTube channel, or any site with an RSS or Atom feed",
                },
                "save_media": {
                    "type": "boolean", "title": "Save photos and videos", "default": true,
                },
            },
            "required": ["channel"],
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn ok(text: &str) -> ChannelInput {
        ChannelInput::validate(&json!({"channel": text})).unwrap()
    }

    fn refused(text: &str) -> String {
        ChannelInput::validate(&json!({"channel": text})).unwrap_err()[0].msg.clone()
    }

    #[test]
    fn core015_every_way_to_write_a_telegram_channel_is_one_channel() {
        for text in [
            "@Harbour_Watch",
            "t.me/harbour_watch",
            " https://t.me/s/Harbour_Watch ",
            "https://t.me/harbour_watch/271?single",
            "https://telegram.me/harbour_watch",
        ] {
            let input = ok(text);
            assert_eq!(input.channel, "https://t.me/harbour_watch", "{text}");
            assert_eq!(input.source, Source::Telegram("harbour_watch".to_owned()));
            assert!(input.save_media);
        }
    }

    #[test]
    fn core015_a_youtube_channel_is_read_from_its_feed() {
        let input = ok("https://www.youtube.com/channel/UCabc-_123/videos");
        assert_eq!(input.channel, "https://www.youtube.com/channel/UCabc-_123");
        assert_eq!(
            input.source,
            Source::Feed("https://www.youtube.com/feeds/videos.xml?channel_id=UCabc-_123".to_owned())
        );
        // A handle has no address of its own for the feed; the page names it.
        assert_eq!(
            ok("youtube.com/@harbour").source,
            Source::Feed("https://youtube.com/@harbour".to_owned())
        );
    }

    #[test]
    fn core015_what_needs_an_account_or_is_private_is_refused_with_the_reason() {
        assert!(refused("https://x.com/harbour").starts_with("X shows posts only"));
        assert!(refused("https://m.facebook.com/harbour").starts_with("Facebook"));
        assert!(refused("https://t.me/+AbCdEf").contains("private"));
        assert!(refused("https://t.me/joinchat/AbCdEf").contains("private"));
        assert!(refused("https://t.me/c/123456/7").contains("private"));
        assert_eq!(refused(" "), "Field required");
        assert_eq!(refused("ftp://a.example/feed"), "URL scheme should be 'http' or 'https'");
        assert!(refused("https://me:secret@a.example/feed").contains("password"));
        // A site whose name only ends like one of them is another site.
        assert_eq!(ok("https://netflix.com/feed").channel, "https://netflix.com/feed");
    }

    #[test]
    fn an_internal_address_is_refused() {
        assert!(refused("http://127.0.0.1/feed").contains("non-public"));
        assert!(refused("http://worker.internal/feed").contains("internal"));
    }

    #[test]
    fn the_stored_input_reads_the_same_again() {
        for text in ["@harbour", "https://www.youtube.com/channel/UCabc", "https://a.example/feed#x"] {
            let input = ok(text);
            assert_eq!(ChannelInput::validate(&input.dump().unwrap()).unwrap(), input);
        }
    }
}
