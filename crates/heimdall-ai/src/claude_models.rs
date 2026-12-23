//! What differs between Claude models and isn't in a reply: the picture size a model takes, what it
//! bills for reading its prompt cache and how many strict tools it takes. Read off the model's id; an id that says nothing gets the
//! cautious answer.

use heimdall_imaging::ImageLimits;

/// The family and version in a model id: `claude-opus-5-6` is `("opus", (5, 6))`, and so is the same
/// id with a date behind it. The oldest ids name the version first (`claude-3-5-sonnet-20241022`) and
/// give no family.
fn family_and_version(model: &str) -> Option<(&str, (u32, u32))> {
    let mut parts = model.strip_prefix("claude-")?.split('-').peekable();
    let family = parts.next_if(|p| !p.starts_with(|c: char| c.is_ascii_digit())).unwrap_or("");
    let major = parts.next()?.parse().ok()?;
    // Anything longer than two digits is a date.
    let minor = parts.next().filter(|p| p.len() <= 2).and_then(|p| p.parse().ok()).unwrap_or(0);
    Some((family, (major, minor)))
}

/// The largest picture the model takes without the API shrinking it: high resolution from Claude 4.7
/// on.
pub fn image_limits(model: &str) -> ImageLimits {
    match family_and_version(model) {
        Some((_, version)) if version >= (4, 7) => ImageLimits::CLAUDE_HIGH_RESOLUTION,
        _ => ImageLimits::CLAUDE_STANDARD,
    }
}

/// What a token read from the prompt cache costs, in thousandths of an input token. The models listed
/// have their own rate; every other one bills a tenth, which is also the highest rate, so a model
/// Heimdall doesn't know is never counted short.
pub fn cache_read_per_mille(model: &str) -> i64 {
    match family_and_version(model) {
        Some(("fable" | "mythos", (5, 1 | 2))) => 25,
        Some(("opus" | "sonnet", (5, 5 | 6))) => 50,
        _ => 100,
    }
}

/// How many tools with strict schemas one request takes: 20 up to Claude 5.5, 256 after it.
pub fn strict_tools(model: &str) -> usize {
    match family_and_version(model) {
        Some((_, version)) if version > (5, 5) => 256,
        _ => 20,
    }
}

/// Whether the model reasons in a request that says nothing about it: every one from Claude 5 on. The
/// ones before either don't unless asked, which would change what a call costs, or refuse the setting.
pub fn thinks_unasked(model: &str) -> bool {
    family_and_version(model).is_some_and(|(_, version)| version >= (5, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai008_picture_limits_by_model() {
        for model in
            ["claude-opus-5-6", "claude-opus-4-7", "claude-haiku-5-5", "claude-sonnet-5", "claude-opus-6"]
        {
            assert_eq!(image_limits(model), ImageLimits::CLAUDE_HIGH_RESOLUTION, "{model}");
        }
        for model in [
            "claude-opus-4-6",
            "claude-haiku-4-5-20251001",
            "claude-opus-4-20250514",
            "claude-3-5-sonnet-20241022",
            "claude-next",
            "my-proxy-model",
            "",
        ] {
            assert_eq!(image_limits(model), ImageLimits::CLAUDE_STANDARD, "{model}");
        }
    }

    #[test]
    fn ai012_which_models_reason_unasked() {
        for model in ["claude-opus-5-6", "claude-sonnet-5", "claude-haiku-5-5", "claude-fable-5-2"] {
            assert!(thinks_unasked(model), "{model}");
        }
        for model in ["claude-opus-4-8", "claude-haiku-4-5-20251001", "claude-next", "my-proxy-model"] {
            assert!(!thinks_unasked(model), "{model}");
        }
    }

    #[test]
    fn ai012_strict_tools_by_model() {
        for (model, most) in
            [("claude-opus-5-6", 256), ("claude-opus-5-5", 20), ("claude-opus-4-8", 20), ("claude-next", 20)]
        {
            assert_eq!(strict_tools(model), most, "{model}");
        }
    }

    #[test]
    fn ai011_cache_read_rate_by_model() {
        for (model, rate) in [
            ("claude-opus-5-6", 50),
            ("claude-opus-5-5-20260301", 50),
            ("claude-sonnet-5-6", 50),
            ("claude-fable-5-2", 25),
            ("claude-fable-5", 100),
            ("claude-opus-5", 100),
            ("claude-haiku-5-5", 100),
            ("claude-opus-5-7", 100),
            ("my-proxy-model", 100),
        ] {
            assert_eq!(cache_read_per_mille(model), rate, "{model}");
        }
    }
}
