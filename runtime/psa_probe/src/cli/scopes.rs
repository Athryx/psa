//! Process trees that expose agent commands, and their command directories.

use psa::api::probes::{CliScope, Uuid};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// A spawned process whose descendants may invoke its scope's commands.
#[derive(Debug)]
pub struct ActiveScope {
    pub id: String,
    pub commands: Vec<String>,
    /// PID of the spawned process, which leads its own process group.
    pub root: u32,
}

/// Active scopes by root PID.
#[derive(Default)]
pub struct Scopes {
    roots: Mutex<HashMap<u32, Arc<ActiveScope>>>,
}

impl Scopes {
    /// Record `root`'s scope until the guard drops.
    pub fn insert(self: &Arc<Self>, root: u32, scope: CliScope) -> RootGuard {
        let scope = Arc::new(ActiveScope {
            id: scope.id,
            commands: scope.commands,
            root,
        });
        self.roots
            .lock()
            .expect("scopes poisoned")
            .insert(root, scope);
        RootGuard {
            scopes: Arc::clone(self),
            root,
        }
    }

    fn get(&self, pid: u32) -> Option<Arc<ActiveScope>> {
        self.roots
            .lock()
            .expect("scopes poisoned")
            .get(&pid)
            .cloned()
    }

    /// The scope `pid` belongs to: that of its nearest ancestor rooting one,
    /// or, for a process reparented away from its tree, that of its process
    /// group or session, whose leader is the spawned process.
    pub async fn resolve(&self, pid: u32) -> Option<Arc<ActiveScope>> {
        let own = read_stat(pid).await?;
        let mut current = pid;
        let mut stat = Some(own);
        // Bounded in case PIDs are reused into a cycle while walking.
        for _ in 0..1024 {
            if let Some(scope) = self.get(current) {
                return Some(scope);
            }
            let Some(parent) = stat.map(|stat| stat.parent).filter(|parent| *parent > 1) else {
                break;
            };
            current = parent;
            stat = read_stat(current).await;
        }

        self.get(own.group).or_else(|| self.get(own.session))
    }
}

/// Removes a root's scope when its process ends.
pub struct RootGuard {
    scopes: Arc<Scopes>,
    root: u32,
}

impl Drop for RootGuard {
    fn drop(&mut self) {
        self.scopes
            .roots
            .lock()
            .expect("scopes poisoned")
            .remove(&self.root);
    }
}

#[derive(Debug, Clone, Copy)]
struct ProcessStat {
    parent: u32,
    group: u32,
    session: u32,
}

async fn read_stat(pid: u32) -> Option<ProcessStat> {
    let text = tokio::fs::read_to_string(format!("/proc/{pid}/stat"))
        .await
        .ok()?;
    parse_stat(&text)
}

/// Fields after the parenthesized command name, which may itself hold spaces
/// and parentheses: state, parent PID, process group, session.
fn parse_stat(text: &str) -> Option<ProcessStat> {
    let rest = &text[text.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace().skip(1);
    Some(ProcessStat {
        parent: fields.next()?.parse().ok()?,
        group: fields.next()?.parse().ok()?,
        session: fields.next()?.parse().ok()?,
    })
}

/// A directory of command links for one spawned process.
pub struct ScopeDirectory {
    root: PathBuf,
    pub bin: PathBuf,
}

impl ScopeDirectory {
    /// Link every command in `scope` to `executable` in a new directory under `parent`.
    pub async fn create(parent: &Path, executable: &Path, scope: &CliScope) -> io::Result<Self> {
        let invalid = |message: String| io::Error::new(io::ErrorKind::InvalidInput, message);
        if !CliScope::is_valid_id(&scope.id) {
            return Err(invalid(format!("invalid command scope ID: {:?}", scope.id)));
        }
        if let Some(name) = scope
            .commands
            .iter()
            .find(|name| !CliScope::is_valid_command(name))
        {
            return Err(invalid(format!("invalid command name: {name:?}")));
        }

        let root = parent.join(Uuid::new_v4().simple().to_string());
        let directory = Self {
            bin: root.join("bin"),
            root,
        };
        let created = async {
            tokio::fs::create_dir_all(&directory.bin).await?;
            for name in &scope.commands {
                tokio::fs::symlink(executable, directory.bin.join(name)).await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = created {
            directory.remove().await;
            return Err(error);
        }
        Ok(directory)
    }

    pub async fn remove(self) {
        let _ = tokio::fs::remove_dir_all(&self.root).await;
    }
}

#[cfg(test)]
#[path = "../tests/cli/scopes_tests.rs"]
mod tests;
