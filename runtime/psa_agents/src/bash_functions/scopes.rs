//! Scopes of bash sessions that expose commands, keyed by the ID the probe reports.

use super::BashFunctionEntry;
use psa::api::{AgentId, ProbeId, SessionId, probes::CliScope};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// The agent and bash session a scope belongs to, and the commands it offers.
pub struct ScopeRegistration {
    /// Probe running the session; requests from other probes are refused.
    pub probe_id: ProbeId,
    pub agent_id: AgentId,
    pub session_id: SessionId,
    /// Name of the bash session.
    pub bash_session: String,
    /// Tool call that started the bash session.
    pub tool_call_id: Option<String>,
    pub functions: Arc<[BashFunctionEntry]>,
}

/// Registered scopes. Shared by clones; a registration lasts until its guard drops.
#[derive(Clone, Default)]
pub struct BashScopes {
    scopes: Arc<Mutex<HashMap<String, Arc<ScopeRegistration>>>>,
}

impl BashScopes {
    pub fn register(&self, registration: ScopeRegistration) -> ScopeGuard {
        let id = psa::api::probes::Uuid::new_v4().simple().to_string();
        let commands = registration
            .functions
            .iter()
            .map(BashFunctionEntry::name)
            .collect();
        self.scopes
            .lock()
            .expect("scope registry poisoned")
            .insert(id.clone(), Arc::new(registration));

        ScopeGuard {
            scope: CliScope { id, commands },
            scopes: self.clone(),
        }
    }

    /// The scope `id`, if `probe` registered it.
    pub fn lookup(&self, probe: ProbeId, id: &str) -> Option<Arc<ScopeRegistration>> {
        let scopes = self.scopes.lock().expect("scope registry poisoned");
        scopes
            .get(id)
            .filter(|scope| scope.probe_id == probe)
            .cloned()
    }

    fn remove(&self, id: &str) {
        self.scopes
            .lock()
            .expect("scope registry poisoned")
            .remove(id);
    }
}

/// Keeps a scope registered; held by the bash session that exposes it.
pub struct ScopeGuard {
    scope: CliScope,
    scopes: BashScopes,
}

impl ScopeGuard {
    /// What to pass the probe when spawning the session.
    pub fn cli_scope(&self) -> &CliScope {
        &self.scope
    }
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        self.scopes.remove(&self.scope.id);
    }
}
