//! The actions of the subscriptions (AI-014, ADR-0060, card S2): one question to a provider's own
//! program, which the operator signed in to with their own account.
//!
//! The API names a provider and a model. Which program that is, how it is started and what it can reach
//! are the helper's own affair.

use serde::{Deserialize, Serialize};

use crate::action::{Action, Interactive, Nothing, Progress};
use crate::coding::Bytes;

/// Whose program answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// Claude Code.
    Claude,
    /// GitHub Copilot.
    Copilot,
    /// Grok Build.
    Grok,
}

impl Provider {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Copilot, Self::Grok];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Copilot => "copilot",
            Self::Grok => "grok",
        }
    }
}

/// Asks a model one question. It gets no tool, and nothing of the conversation is kept.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub provider: Provider,
    pub model: String,
    pub system: String,
    pub prompt: String,
    pub pictures: Vec<Picture>,
    /// How hard the model should think, in the provider's own words.
    pub effort: Option<String>,
}

impl std::fmt::Debug for Ask {
    /// Without the question, which is about a case.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { provider, model, pictures, effort, .. } = self;
        write!(f, "Ask({provider:?}, {model}, {} pictures, {effort:?})", pictures.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Picture {
    pub label: String,
    pub media_type: String,
    pub data: Bytes,
}

impl Action for Ask {
    const NAME: &'static str = "ask";
    type Event = Progress;
    type Output = Answer;
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    /// The model that answered, when the program says.
    pub model: Option<String>,
    pub usage: Option<Usage>,
    pub end: AnswerEnd,
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Answer({:?}, {:?}, {:?})", self.model, self.usage, self.end)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerEnd {
    Complete,
    /// It got longer than the model may write.
    CutOff,
    /// The model declined.
    Refused,
}

/// Tokens, with those that were read from a cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// The models the operator's account can use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskModels {
    pub provider: Provider,
}

impl Action for AskModels {
    const NAME: &'static str = "ask_models";
    type Event = Progress;
    type Output = Models;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Models {
    pub models: Vec<Model>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// It takes pictures.
    pub vision: bool,
}

/// Signs in through the program's own flow. The sign-in stays in a volume on the operator's computer
/// and never comes to Heimdall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskSignIn {
    pub provider: Provider,
}

impl Action for AskSignIn {
    const NAME: &'static str = "ask_sign_in";
    type Event = SignInEvent;
    type Output = SignedIn;
}

impl Interactive for AskSignIn {
    type Message = SignInCode;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignInEvent {
    Progress {
        text: String,
    },
    /// The operator opens `url` in their own browser.
    Open {
        url: String,
        /// What they type in there.
        code: Option<String>,
        /// The page gives them a code to bring back: a [`SignInCode`].
        wants_code: bool,
    },
}

/// The code the provider's page gave the operator.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignInCode {
    pub code: String,
}

impl std::fmt::Debug for SignInCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SignInCode({})", self.code.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedIn {}

/// Deletes the sign-in from the operator's computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskSignOut {
    pub provider: Provider,
}

impl Action for AskSignOut {
    const NAME: &'static str = "ask_sign_out";
    type Event = Nothing;
    type Output = SignedOut;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedOut {}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_question_has_one_shape_on_the_wire_and_never_prints() {
        let ask = Ask {
            provider: Provider::Claude,
            model: "opus".into(),
            system: "secret system".into(),
            prompt: "secret prompt".into(),
            pictures: vec![Picture {
                label: "photo 1".into(),
                media_type: "image/png".into(),
                data: Bytes(vec![1, 2, 3]),
            }],
            effort: None,
        };
        let wire = json!({
            "provider": "claude", "model": "opus", "system": "secret system", "prompt": "secret prompt",
            "pictures": [{"label": "photo 1", "media_type": "image/png", "data": "AQID"}], "effort": null,
        });
        assert_eq!(serde_json::to_value(&ask).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Ask>(wire).unwrap(), ask);
        assert_eq!(format!("{ask:?}"), "Ask(Claude, opus, 1 pictures, None)");
        let code = SignInCode { code: "hunter2".into() };
        assert_eq!(format!("{code:?}"), "SignInCode(7)");
    }

    #[test]
    fn a_provider_is_named_as_it_is_written() {
        for provider in Provider::ALL {
            assert_eq!(serde_json::to_value(provider).unwrap(), json!(provider.as_str()));
        }
    }
}
