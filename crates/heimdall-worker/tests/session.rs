//! The tools of the catalogue in a session (AI-012), those of a case investigation (AI-009) included: every
//! one the agent may be offered has an input schema the model takes.
#![allow(clippy::unwrap_used)]

use heimdall_agent::guard;
use heimdall_agent::rules::is_offered;
use heimdall_agent::session::{case, looking, words};
use heimdall_ai::conversation::{Conversation, Tool};
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_geoint_types::{ToolApproval, ToolOffer};

#[test]
fn ai012_every_tool_of_the_catalogue_can_be_offered_in_a_session() {
    let registry = heimdall_adapters::registry(&[]).unwrap();
    let mut tools = looking::tools();
    tools.extend(case::tools());
    let mut unusable = Vec::new();
    for registered in registry.iter().filter(|r| is_offered(&r.adapter.meta().name, true)) {
        let meta = registered.adapter.meta();
        let offer = ToolOffer {
            tool: meta.name.clone(),
            title: meta.title.clone(),
            approval: ToolApproval::Auto,
            input_schema: registered.adapter.input_schema().as_object().unwrap().clone(),
        };
        match words::job_tool(&offer, guard::leaves(meta), true) {
            Some(tool) => tools.push(tool),
            None => unusable.push(meta.name.clone()),
        }
    }
    assert_eq!(unusable, Vec::<String>::new());
    let tools: Vec<Tool> = tools
        .into_iter()
        .map(|t| Tool { name: t.name, description: t.description, input_schema: t.input_schema })
        .collect();
    let prompt = RenderedPrompt::new("test.v1", "", "Look.");
    assert!(tools.len() > 15, "{} tools", tools.len());
    Conversation::new(&prompt, &tools).unwrap();
}

/// AI-013: which calls are checked for private details of the case before they run. A tool that isn't
/// named here sends its input out, or has to be looked at.
#[test]
fn ai013_only_the_tools_that_work_on_this_machine_go_unchecked() {
    let registry = heimdall_adapters::registry(&[]).unwrap();
    let mut stay: Vec<&str> = registry
        .iter()
        .map(|r| r.adapter.meta())
        .filter(|meta| is_offered(&meta.name, true) && !guard::leaves(meta))
        .map(|meta| meta.name.as_str())
        .collect();
    stay.sort_unstable();
    assert_eq!(
        stay,
        [
            "geo_suncalc",
            "inv_phone",
            "media_c2pa",
            "media_crop",
            "media_keyframes",
            "media_metadata",
            "media_ocr",
            "media_transcribe",
            "media_watch",
        ]
    );
}
