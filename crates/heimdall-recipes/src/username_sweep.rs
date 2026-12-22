//! `username_sweep` (INV-001): the accounts a username has across platforms, then their profile
//! pictures, saved as evidence with the perceptual hash every saved image gets.

use heimdall_adapter_sdk::InputError;
use heimdall_fusion::THUMBS_ADAPTER;
use heimdall_fusion::hits::http_url;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::recipe::{Plan, Recipe, Seen, Want, in_range, read, unique};

pub const SEARCH: &str = "inv_username";
/// Saves pictures by address, over the run's egress route.
pub const PICTURES: &str = THUMBS_ADAPTER;

/// What one [`PICTURES`] run takes.
const MAX_PICTURES: usize = heimdall_jobs::thumbs::MAX_URLS;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    username: String,
    #[serde(default = "depth")]
    depth: u32,
    #[serde(default = "avatars")]
    avatars: bool,
}

fn depth() -> u32 {
    1
}

fn avatars() -> bool {
    true
}

pub struct UsernameSweep;

impl Recipe for UsernameSweep {
    fn name(&self) -> &'static str {
        "username_sweep"
    }

    fn title(&self) -> &'static str {
        "Username sweep"
    }

    fn summary(&self) -> &'static str {
        "Finds the accounts that use a username, then saves their profile pictures as evidence."
    }

    fn steps(&self) -> &'static [(&'static str, &'static str)] {
        &[("accounts", "Accounts with this username"), ("avatars", "Their profile pictures")]
    }

    fn tools(&self) -> &'static [&'static str] {
        &[SEARCH, PICTURES]
    }

    fn first_tools(&self) -> &'static [&'static str] {
        &[SEARCH]
    }

    fn reads(&self) -> &'static [&'static str] {
        &["AccountHit"]
    }

    fn starts_from(&self) -> &'static [(&'static str, &'static str)] {
        &[("UserAccount", "username")]
    }

    fn input_schema(&self) -> Value {
        json!({
            "title": "Username sweep",
            "type": "object",
            "properties": {
                "username": {"type": "string", "title": "Username", "minLength": 1, "maxLength": 101},
                "depth": {
                    "type": "integer", "title": "Hops through usernames found on profiles",
                    "default": 1, "minimum": 0, "maximum": 3,
                },
                "avatars": {"type": "boolean", "title": "Save profile pictures", "default": true},
            },
            "required": ["username"],
        })
    }

    fn check(&self, input: &Map<String, Value>) -> Result<Map<String, Value>, Vec<InputError>> {
        let (typed, map) = read::<Input>(input)?;
        let mut errors = Vec::new();
        in_range("depth", typed.depth, 0, 3, &mut errors);
        if errors.is_empty() { Ok(map) } else { Err(errors) }
    }

    fn plan(&self, step: &str, seen: &Seen<'_>) -> Plan {
        let Some(input) = seen.input_as::<Input>() else {
            return Plan::Skip("the recipe's input can't be read".to_owned());
        };
        match step {
            "accounts" => {
                let about = json!({"username": input.username, "depth": input.depth});
                Plan::Run { wants: vec![Want::fields(SEARCH, about)], note: None }
            }
            "avatars" if !input.avatars => Plan::Skip("profile pictures were not asked for".to_owned()),
            "avatars" => {
                // An address a site wrote badly must not cost the others theirs.
                let mut urls = unique(
                    seen.of_kind("AccountHit")
                        .filter_map(|hit| http_url(&hit["avatar_url"], "avatar_url").ok()),
                );
                if urls.is_empty() {
                    return Plan::Skip("no account shows a profile picture".to_owned());
                }
                let all = urls.len();
                urls.truncate(MAX_PICTURES);
                let note = (all > MAX_PICTURES).then(|| format!("{MAX_PICTURES} of {all} pictures saved"));
                Plan::Run { wants: vec![Want::fields(PICTURES, json!({"urls": urls}))], note }
            }
            other => Plan::Skip(format!("there is no step {other}")),
        }
    }
}
