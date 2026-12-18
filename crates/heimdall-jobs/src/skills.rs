//! `ctx.skills`: the geolocation skill registry for `ai` adapter runs (13 §5, GEO-013). Port of
//! `jobs/skills.py`. Adapters can't depend on `heimdall-geoint`; this is their read-only view of it.
//! The registry is loaded once per context, off the async threads (it reads and lints every
//! package of the pack).

use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::SkillSession;
use heimdall_adapter_sdk::context::{SkillChoice, SkillInfo, SkillReason};
use heimdall_core::AdapterError;
use heimdall_geoint::registry::{Reason, Skill, SkillError, SkillRegistry};
use tokio::sync::OnceCell;

/// Loads the registry (the worker passes the operator's pack; tests pass their own).
pub type SkillLoader = Arc<dyn Fn() -> Result<SkillRegistry, String> + Send + Sync>;

pub fn skill_info(skill: &Skill) -> SkillInfo {
    SkillInfo {
        id: skill.id.clone(),
        version: skill.version.clone(),
        reference: skill.reference(),
        description: skill.description.clone(),
        clue_types: skill.clue_types.clone(),
        scene_tags: skill.scene_tags.clone(),
        regions: skill.regions.clone(),
        tools: skill.tools.clone(),
        references: skill.references.clone(),
    }
}

fn reason(r: Reason) -> SkillReason {
    match r {
        Reason::Requested => SkillReason::Requested,
        Reason::Always => SkillReason::Always,
        Reason::Scene => SkillReason::Scene,
    }
}

fn refused(err: SkillError) -> AdapterError {
    AdapterError::parse_error(format!("skills: {err}"))
}

pub struct WorkerSkills {
    load: Option<SkillLoader>,
    registry: OnceCell<Arc<SkillRegistry>>,
}

impl WorkerSkills {
    /// With no loader the catalogue is empty (no pack mounted).
    pub fn new(load: Option<SkillLoader>) -> Self {
        Self { load, registry: OnceCell::new() }
    }

    async fn get(&self) -> Result<Arc<SkillRegistry>, AdapterError> {
        self.registry
            .get_or_try_init(|| async {
                let Some(load) = self.load.clone() else { return Ok(Arc::new(SkillRegistry::default())) };
                tokio::task::spawn_blocking(move || load())
                    .await
                    .map_err(|e| AdapterError::not_configured(format!("skills: {e}")))?
                    .map(Arc::new)
                    .map_err(|e| AdapterError::not_configured(format!("skills: {e}")))
            })
            .await
            .cloned()
    }
}

#[async_trait]
impl SkillSession for WorkerSkills {
    async fn catalogue(&self) -> Result<Vec<SkillInfo>, AdapterError> {
        Ok(self.get().await?.catalogue().into_iter().map(skill_info).collect())
    }

    async fn catalogue_text(&self) -> Result<String, AdapterError> {
        Ok(self.get().await?.render_catalogue())
    }

    async fn select(
        &self,
        scene_tags: &[String],
        requested: &[String],
        countries: Option<&[String]>,
    ) -> Result<Vec<SkillChoice>, AdapterError> {
        let registry = self.get().await?;
        let tags: Vec<&str> = scene_tags.iter().map(String::as_str).collect();
        let wanted: Vec<&str> = requested.iter().map(String::as_str).collect();
        let countries: Option<Vec<&str>> = countries.map(|cs| cs.iter().map(String::as_str).collect());
        Ok(registry
            .select(&tags, &wanted, countries.as_deref())
            .into_iter()
            .map(|p| SkillChoice {
                skill: skill_info(p.skill),
                reason: reason(p.reason),
                downweighted: p.downweighted,
            })
            .collect())
    }

    async fn render(&self, skill_id: &str) -> Result<String, AdapterError> {
        self.get().await?.render_skill(skill_id).map_err(refused)
    }

    async fn reference(&self, skill_id: &str, name: &str) -> Result<String, AdapterError> {
        let registry = self.get().await?;
        let (skill_id, name) = (skill_id.to_owned(), name.to_owned());
        tokio::task::spawn_blocking(move || registry.read_reference(&skill_id, &name))
            .await
            .map_err(|e| AdapterError::parse_error(format!("skills: {e}")))?
            .map_err(refused)
    }
}
