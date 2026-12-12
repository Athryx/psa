//! Session-scoped owners. Installed agent bundles borrow handles, never ownership.
use super::{
    CleanupError,
    decision_models::DecisionHandle,
    messaging::{CoordinatorRuntime, SessionMessaging},
    reprompt::{RepromptHandle, RepromptScheduler},
};
use futures_util::future::BoxFuture;
use psa::api::SessionId;
use psa_agents::factory::{SessionComponents, SessionComponentsHandle};
use psa_agents::{
    lifecycle::{AgentLifecycleEvent, SessionLifecycleHook},
    runtime_handle::RuntimeHandle,
};

#[derive(Clone)]
pub struct SessionBundleHandle {
    messaging: SessionMessaging,
    decisions: DecisionHandle,
    reprompts: RepromptHandle,
}
impl SessionBundleHandle {
    pub fn messaging(&self) -> SessionMessaging {
        self.messaging.clone()
    }
    pub(crate) fn decisions(&self) -> DecisionHandle {
        self.decisions.clone()
    }
    pub fn reprompts(&self) -> RepromptHandle {
        self.reprompts.clone()
    }
}

pub struct SessionBundleResources {
    lifecycle_hooks: Vec<Box<dyn SessionLifecycleHook>>,
    messaging: CoordinatorRuntime,
    decisions: DecisionHandle,
    reprompts: RepromptScheduler,
}
impl SessionBundleResources {
    /// Without a provider registry, decision calls fail with a configuration error.
    pub fn start(
        session: SessionId,
        sessions: RuntimeHandle,
        providers: Option<psa_models::ProviderRegistry>,
    ) -> Self {
        let decisions = DecisionHandle::new(providers, sessions.model_catalog().cloned());
        let reprompts = RepromptScheduler::start(session, sessions.clone());
        let messaging = CoordinatorRuntime::start(session, sessions);
        let lifecycle_hooks: Vec<Box<dyn SessionLifecycleHook>> =
            vec![Box::new(messaging.handle()), Box::new(reprompts.handle())];
        Self {
            messaging,
            lifecycle_hooks,
            decisions,
            reprompts,
        }
    }
    pub fn handle(&self) -> SessionBundleHandle {
        SessionBundleHandle {
            messaging: self.messaging.handle(),
            decisions: self.decisions.clone(),
            reprompts: self.reprompts.handle(),
        }
    }
    pub(crate) fn notify(&self, event: AgentLifecycleEvent) {
        for hook in &self.lifecycle_hooks {
            hook.notify(event.clone());
        }
    }
    pub async fn cleanup(&mut self) -> Result<(), CleanupError> {
        let (messaging, reprompts) =
            tokio::join!(self.messaging.cleanup(), self.reprompts.cleanup());
        messaging.and(reprompts)
    }
}

impl SessionComponents for SessionBundleResources {
    fn handle(&self) -> SessionComponentsHandle {
        SessionComponentsHandle::new(SessionBundleResources::handle(self))
    }

    fn notify(&self, event: AgentLifecycleEvent) {
        SessionBundleResources::notify(self, event);
    }

    fn cleanup(&mut self) -> BoxFuture<'_, Result<(), CleanupError>> {
        Box::pin(SessionBundleResources::cleanup(self))
    }
}
