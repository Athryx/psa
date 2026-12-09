//! The Review completion policy: a hidden reviewer agent decides when the
//! agent is done. See [`crate::hooks::review`].
use super::{Bundle, CleanupError, HookStage, InstallError, Installer};
use crate::hooks::review::{ReviewHook, ReviewSettings};
use psa::api::ModelSelection;
use psa_agents::Agent;
use psa_store::Session;

/// Owns the review hook, whose reviewer bookkeeping it keeps across workers.
pub struct ReviewBundle {
    hook: ReviewHook,
}

impl ReviewBundle {
    pub fn new(model: ModelSelection, prompt: Option<String>, max_rejections: u32) -> Self {
        Self {
            hook: ReviewHook::new(ReviewSettings {
                model,
                prompt,
                max_rejections,
            }),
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
        installer.add_hook(HookStage::AfterRequest, self.hook.clone());
        Ok(())
    }

    async fn cleanup(&mut self) -> Result<(), CleanupError> {
        Ok(())
    }
}
