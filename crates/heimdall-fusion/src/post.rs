//! What the address of a post says by itself: the platform, the account and, on platforms that build
//! the time into a post's number, when it was posted (INV-010). Pure, and no request is made.
//!
//! | Platform | Number | Time |
//! |----------|--------|------|
//! | X | snowflake | milliseconds since 2010-11-04T01:42:54.657Z, above the low 22 bits |
//! | TikTok | 64 bits | Unix seconds in the high 32 bits |
//! | Instagram | the shortcode, base 64 | milliseconds since 2011-08-24T21:07:01.721Z, above the low 23 bits |
//!
//! Checked against the posts yt-dlp's own tests name with a time (the counts are in the README): X
//! agrees to the second, TikTok and Instagram are up to a minute and a half early, which fits the start
//! of the upload.

use heimdall_ftm::pyurl::urlsplit;
use time::{Duration, OffsetDateTime};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post {
    /// The platform as `inv_username` writes it, so both find the same `UserAccount`.
    pub service: &'static str,
    /// The account the address names. X shows a post under any name, so what the platform itself
    /// says about the poster comes before this.
    pub username: Option<String>,
    /// What tells the post from others of the platform, whichever way its address is written.
    pub id: String,
    /// The time in its number.
    pub at: Option<OffsetDateTime>,
}

const X_EPOCH_MS: u64 = 1_288_834_974_657;
/// X numbered posts one by one until November 2010 and had reached 3·10¹⁰.
const X_FIRST_DATED: u64 = 1 << 40;
/// TikTok opened in 2016, as Musical.ly in 2014; a smaller number holds no time.
const TIKTOK_FIRST: u64 = 1_388_534_400;
const INSTAGRAM_EPOCH_MS: u64 = 1_314_220_021_721;
/// Instagram's numbers from before the scheme all fall on its first day.
const INSTAGRAM_FIRST_MS: u64 = 86_400_000;
const INSTAGRAM_DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
/// A private post's shortcode has this many more characters.
const INSTAGRAM_KEY: usize = 28;

/// Reads the address of one post; `None` for any other page.
pub fn read(url: &str) -> Option<Post> {
    let parts = urlsplit(url).ok()?;
    let host = parts.hostname()?;
    let host = ["www.", "mobile.", "m.", "web."].iter().find_map(|p| host.strip_prefix(p)).unwrap_or(&host);
    let path: Vec<&str> = parts.path.split('/').filter(|s| !s.is_empty()).collect();
    match host {
        "x.com" | "twitter.com" => x(&path),
        "tiktok.com" => tiktok(&path),
        "instagram.com" => instagram(&path),
        "t.me" | "telegram.me" => telegram(&path),
        "facebook.com" => facebook(&path),
        "bsky.app" => bluesky(&path),
        "threads.net" | "threads.com" => threads(&path),
        _ => None,
    }
}

/// The account's page on a platform [`read`] knows.
pub fn profile_url(service: &str, username: &str) -> Option<String> {
    let base = match service {
        "Twitter" => "https://x.com/",
        "TikTok" => "https://www.tiktok.com/@",
        "Instagram" => "https://www.instagram.com/",
        "Telegram" => "https://t.me/",
        "Facebook" => "https://www.facebook.com/",
        "Bluesky" => "https://bsky.app/profile/",
        "Threads" => "https://www.threads.com/@",
        _ => return None,
    };
    Some(format!("{base}{username}"))
}

fn x(path: &[&str]) -> Option<Post> {
    let (user, id) = match path {
        ["i", "web", "status", id, ..] | ["i", "status", id, ..] => (None, id),
        [user, "status" | "statuses", id, ..] => (handle(user), id),
        _ => return None,
    };
    let number = digits(id)?;
    let at = (number >= X_FIRST_DATED).then(|| unix_ms((number >> 22) + X_EPOCH_MS)).flatten();
    Some(Post { service: "Twitter", username: user, id: number.to_string(), at })
}

fn tiktok(path: &[&str]) -> Option<Post> {
    let [user, "video" | "photo", id, ..] = path else { return None };
    let number = digits(id)?;
    // An account can also be written as a long internal id, which is no name.
    let username = user.strip_prefix('@').filter(|u| !u.starts_with("MS4wLjAB")).and_then(handle);
    let seconds = number >> 32;
    let at = (seconds >= TIKTOK_FIRST).then(|| unix_ms(seconds * 1000)).flatten();
    Some(Post { service: "TikTok", username, id: number.to_string(), at })
}

fn instagram(path: &[&str]) -> Option<Post> {
    let (user, code) = match path {
        ["p" | "tv" | "reel" | "reels", code, ..] => (None, *code),
        [user, "p" | "tv" | "reel" | "reels", code, ..] => (handle(user), *code),
        _ => return None,
    };
    if code == "audio" || !code.bytes().all(|c| INSTAGRAM_DIGITS.contains(&c)) {
        return None;
    }
    let public = if code.len() > INSTAGRAM_KEY { &code[..code.len() - INSTAGRAM_KEY] } else { code };
    let number = public.bytes().try_fold(0u64, |n, c| {
        let digit = INSTAGRAM_DIGITS.iter().position(|d| *d == c)?;
        n.checked_mul(64)?.checked_add(u64::try_from(digit).ok()?)
    });
    let at = number.map(|n| n >> 23).filter(|ms| *ms >= INSTAGRAM_FIRST_MS);
    let at = at.and_then(|ms| unix_ms(ms + INSTAGRAM_EPOCH_MS));
    Some(Post { service: "Instagram", username: user, id: code.to_owned(), at })
}

fn telegram(path: &[&str]) -> Option<Post> {
    let (channel, id) = match path {
        // `/c/` holds private channels, by number.
        ["c", ..] => return None,
        ["s", channel, id, ..] | [channel, id, ..] => (handle(channel)?, digits(id)?),
        _ => return None,
    };
    let id = format!("{}/{id}", channel.to_lowercase());
    Some(Post { service: "Telegram", username: Some(channel), id, at: None })
}

fn facebook(path: &[&str]) -> Option<Post> {
    let [user, kind @ ("posts" | "videos" | "photos"), rest @ ..] = path else { return None };
    let last = rest.last()?;
    // An account without a name shows as its number.
    let username = handle(user).filter(|u| digits(u).is_none());
    Some(Post { service: "Facebook", username, id: format!("{user}/{kind}/{last}"), at: None })
}

fn bluesky(path: &[&str]) -> Option<Post> {
    let ["profile", user, "post", id, ..] = path else { return None };
    // The poster's own app makes the time in the number, so it proves nothing.
    let username = handle(user).filter(|u| !u.starts_with("did:"));
    Some(Post { service: "Bluesky", username, id: format!("{user}/{id}"), at: None })
}

fn threads(path: &[&str]) -> Option<Post> {
    let [user, "post", code, ..] = path else { return None };
    let username = user.strip_prefix('@').and_then(handle);
    Some(Post { service: "Threads", username, id: (*code).to_owned(), at: None })
}

fn handle(segment: &str) -> Option<String> {
    let fits = !segment.is_empty() && !segment.contains(['%', '@']) && !segment.contains(char::is_whitespace);
    fits.then(|| segment.to_owned())
}

fn digits(text: &str) -> Option<u64> {
    text.bytes().all(|c| c.is_ascii_digit()).then(|| text.parse().ok()).flatten()
}

fn unix_ms(ms: u64) -> Option<OffsetDateTime> {
    OffsetDateTime::UNIX_EPOCH.checked_add(Duration::milliseconds(i64::try_from(ms).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (address, service, account, the platform's own Unix time), from yt-dlp 2026.12.12's tests.
    const KNOWN: [(&str, &str, Option<&str>, i64); 10] = [
        (
            "https://twitter.com/starwars/status/665052190608723968",
            "Twitter",
            Some("starwars"),
            1_447_395_772,
        ),
        ("https://twitter.com/i/web/status/910031516746514432", "Twitter", None, 1_505_803_395),
        (
            "https://x.com/TopHeroes_/status/2001950365332455490?s=20",
            "Twitter",
            Some("TopHeroes_"),
            1_766_137_136,
        ),
        (
            "https://twitter.com/CTVJLaidlaw/status/1600649710662213632/video/1",
            "Twitter",
            Some("CTVJLaidlaw"),
            1_670_459_604,
        ),
        (
            "https://www.tiktok.com/@patroxofficial/video/6742501081818877190?langCountry=en",
            "TikTok",
            Some("patroxofficial"),
            1_569_860_870,
        ),
        (
            "https://www.tiktok.com/@MS4wLjABAAAATh8Vewkn0LYM7Fo03iec3qKdeCUOcBIouRk1mkiag6h3o_pQu_dUXvZ2EZlGST7_/video/7042692929109986561",
            "TikTok",
            None,
            1_639_754_738,
        ),
        (
            "https://www.tiktok.com/@hara_yoimiya/video/7253412088251534594",
            "TikTok",
            Some("hara_yoimiya"),
            1_688_816_612,
        ),
        ("https://instagram.com/p/aye83DjauH/?foo=bar#abc", "Instagram", None, 1_371_748_545),
        ("https://www.instagram.com/reel/Chunk8-jurw/", "Instagram", None, 1_661_529_231),
        (
            "https://www.instagram.com/instagram/tv/BkfuX9UB-eK/",
            "Instagram",
            Some("instagram"),
            1_530_032_919,
        ),
    ];

    #[test]
    fn inv010_a_posts_number_holds_the_time_the_platform_gives() {
        for (url, service, username, unix) in KNOWN {
            let post = read(url).unwrap_or_else(|| panic!("{url}"));
            assert_eq!((post.service, post.username.as_deref()), (service, username), "{url}");
            let off = post.at.unwrap_or_else(|| panic!("{url}")).unix_timestamp() - unix;
            assert!((-90..=1).contains(&off), "{url}: {off} s");
        }
    }

    #[test]
    fn inv010_one_post_has_one_id_however_its_address_is_written() {
        let id = |url: &str| read(url).map(|p| (p.service, p.id));
        for (a, b) in [
            (
                "https://twitter.com/a_b/status/1732824684683784516",
                "https://mobile.x.com/i/status/1732824684683784516",
            ),
            ("https://t.me/s/Channel/12", "https://t.me/channel/12"),
            ("https://www.instagram.com/p/Chunk8-jurw", "https://instagram.com/user/reel/Chunk8-jurw/"),
        ] {
            assert!(id(a).is_some());
            assert_eq!(id(a), id(b));
        }
    }

    #[test]
    fn inv010_addresses_without_a_time_or_an_account_say_so() {
        // Before X's numbers held a time.
        let old = read("https://twitter.com/jack/status/20");
        assert_eq!(old.map(|p| (p.username, p.at)), Some((Some("jack".to_owned()), None)));
        let account = |url: &str| read(url).map(|p| (p.service, p.username, p.at));
        let named = |service, user: &str| Some((service, Some(user.to_owned()), None));
        assert_eq!(account("https://t.me/rybar/6000"), named("Telegram", "rybar"));
        assert_eq!(account("https://www.facebook.com/nasa/posts/pfbid02x"), named("Facebook", "nasa"));
        assert_eq!(account("https://www.facebook.com/1000123/videos/99"), Some(("Facebook", None, None)));
        assert_eq!(account("https://bsky.app/profile/nasa.gov/post/3k"), named("Bluesky", "nasa.gov"));
        assert_eq!(account("https://www.threads.net/@nasa/post/C1x"), named("Threads", "nasa"));
        for other in [
            "https://x.com/nasa",
            "https://x.com/nasa/status/99999999999999999999",
            "https://t.me/c/123/4",
            "https://www.instagram.com/nasa/",
            "https://www.instagram.com/reels/audio/123/",
            "https://notx.com/a/status/1732824684683784516",
            "https://example.org/a/status/1732824684683784516",
            "not a url",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
    }
}
