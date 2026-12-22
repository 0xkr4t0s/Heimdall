//! The tools of the catalogue in a session (AI-012): every one the agent may be offered has an input
//! schema the model takes.
#![allow(clippy::unwrap_used)]

use heimdall_agent::rules::is_tool;
use heimdall_agent::session::{looking, words};
use heimdall_ai::conversation::{Conversation, Tool};
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_geoint_types::{ToolApproval, ToolOffer};

#[test]
fn ai012_every_tool_of_the_catalogue_can_be_offered_in_a_session() {
    let registry = heimdall_adapters::registry(&[]).unwrap();
    let mut tools = looking::tools();
    let mut unusable = Vec::new();
    for registered in registry.iter().filter(|r| is_tool(&r.adapter.meta().name)) {
        let meta = registered.adapter.meta();
        let offer = ToolOffer {
            tool: meta.name.clone(),
            title: meta.title.clone(),
            approval: ToolApproval::Auto,
            input_schema: registered.adapter.input_schema().as_object().unwrap().clone(),
        };
        match words::job_tool(&offer) {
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
