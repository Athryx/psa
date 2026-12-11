//! The Review completion policy: goal mode in which a hidden reviewer agent
//! decides when a goal is complete. See [`crate::hooks::review`].
use super::{Bundle, CleanupError, HookStage, InstallError, Installer, goal::GoalRuntime};
use crate::hooks::{
    goal::GoalHook,
    review::{ReviewHook, ReviewSettings},
};
use psa::api::ModelSelection;
use psa_agents::Agent;
use psa_store::Session;

/// Owns the goal state shared by the `/goal` handler and the review hook, and
/// the reviewer bookkeeping, across workers.
pub struct ReviewBundle {
    goals: GoalRuntime,
    hook: ReviewHook,
}

impl ReviewBundle {
    pub fn new(model: ModelSelection, prompt: Option<String>, max_rejections: u32) -> Self {
        let goals = GoalRuntime::new();
        let settings = ReviewSettings {
            model,
            prompt,
            max_rejections,
        };
        Self {
            hook: ReviewHook::new(settings, goals.handle()),
            goals,
        }
    }
}

impl Bundle for ReviewBundle {
    fn label(&self) -> String {
        "Review".into()
    }

    fn install(
        &mut self,
        _agent: &Agent,
        _session: &Session,
        installer: &mut Installer,
    ) -> Result<(), InstallError> {
        installer.add_command_hook(GoalHook::reviewed(self.goals.handle()));
        installer.add_hook(HookStage::AfterRequest, self.hook.clone());
        Ok(())
    }

    async fn cleanup(&mut self) -> Result<(), CleanupError> {
        self.goals.shutdown().await;
        Ok(())
    }
}
