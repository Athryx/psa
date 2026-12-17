use crate::{app::Ui, network, reactive::use_ui_subscription};
use client_shared::*;
use dioxus::prelude::*;
use llm_api::providers::ProviderType;

#[cfg(test)]
pub(crate) use crate::transcript_view::EventRow;
use crate::transcript_view::TranscriptView;
use psa::api::*;

#[cfg(test)]
#[path = "tests/views/tab_spinner_tests.rs"]
mod tab_spinner_tests;

/// DOM id the sidebar's edge resizer sizes in the browser during a drag.
pub(crate) const SIDEBAR_ID: &str = "psa-sidebar";

#[component]
pub fn Rail() -> Element {
    let mut ui = use_context::<Signal<Ui>>();
    use_ui_subscription(|state| state.sidebar.clone());
    rsx! {nav{class:"rail","aria-label":"Workspace navigation",
        button{title:"Session browser","aria-label":"Session browser","aria-pressed":!ui.peek().sidebar.collapsed && ui.peek().sidebar.expanded_mode == SidebarMode::Browser,onclick:move |_|ui.write().sidebar.toggle_mode(SidebarMode::Browser),"▤"}
        button{title:"Current session and agents","aria-label":"Current session and agents","aria-pressed":!ui.peek().sidebar.collapsed && ui.peek().sidebar.expanded_mode == SidebarMode::Details,onclick:move |_|ui.write().sidebar.toggle_mode(SidebarMode::Details),"♧"}
        button{title:"Probes and sandboxes","aria-label":"Probes and sandboxes","aria-pressed":!ui.peek().sidebar.collapsed && ui.peek().sidebar.expanded_mode == SidebarMode::Probes,onclick:move |_|ui.write().sidebar.toggle_mode(SidebarMode::Probes),"⧉"}
        div{class:"spacer"}
        button{title:"Settings",onclick:move |_|ui.write().open_settings(crate::app::SETTINGS_FIRST_TAB),"⚙"}
    }}
}

#[component]
pub fn Sidebar() -> Element {
    let mut ui = use_context::<Signal<Ui>>();
    let mut frozen_order = use_signal(|| None::<Vec<SessionId>>);
    let mut session_menu = use_signal(|| None::<(SessionId, f64, f64)>);
    let mut renaming = use_signal(|| None::<SessionId>);
    use_ui_subscription(|state| {
        (
            state.sidebar.clone(),
            state.session_filter.clone(),
            state.sessions.clone(),
            state.fresh_sessions.clone(),
            state.probes.clone(),
            state.connection.clone(),
            state.next_sessions.is_some(),
            state.generation,
            state.creation_target.clone(),
            state.creation_revision,
            state.creation_pending,
            state
                .workspace
                .active_tab()
                .map(|tab| tab.target.session_id),
        )
    });
    let state = ui.peek();
    let current_session = state
        .workspace
        .active_tab()
        .map(|tab| tab.target.session_id);
    match state.sidebar.expanded_mode {
        SidebarMode::Details => {
            return rsx! {aside{id:SIDEBAR_ID,class:"sidebar",style:"width:{state.sidebar.width()}px",Details{}}};
        }
        SidebarMode::Probes => {
            return rsx! {aside{id:SIDEBAR_ID,class:"sidebar",style:"width:{state.sidebar.width()}px",crate::probes_pane::ProbesPane{}}};
        }
        SidebarMode::Browser => {}
    }
    let filter = state.session_filter.clone();
    let mut index = SessionIndex::default();
    for session in &state.sessions {
        if state.connection != "Connected" || state.fresh_sessions.contains(&session.id) {
            index.upsert(session.clone());
        }
    }
    index.fully_loaded = state.next_sessions.is_none();
    let mut groups = index.groups(&filter);
    if let Some(order) = frozen_order.read().as_ref() {
        let ranks: std::collections::HashMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(rank, id)| (*id, rank))
            .collect();
        for group in &mut groups {
            group
                .sessions
                .sort_by_key(|session| ranks.get(&session.id).copied().unwrap_or(usize::MAX));
        }
        groups.sort_by_key(|group| {
            group
                .sessions
                .iter()
                .filter_map(|session| ranks.get(&session.id))
                .min()
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
    let creation_target = state.creation_target.clone();
    let target_in_groups = creation_target.as_ref().is_some_and(|target| {
        groups.iter().any(|group| {
            group.probe_id == target.probe
                && group.working_directory.as_os_str() == std::ffi::OsStr::new(&target.directory)
        })
    });
    let displayed_order: Vec<_> = groups
        .iter()
        .flat_map(|group| group.sessions.iter().map(|session| session.id))
        .collect();
    rsx! {aside{id:SIDEBAR_ID,class:"sidebar",style:"width:{state.sidebar.width()}px",
        onmouseenter: move |_| frozen_order.set(Some(displayed_order.clone())),
        onmouseleave: move |_| frozen_order.set(None),
        div{class:"sessions-heading",
            h2{"Sessions"}
            crate::creation::CreateSessionPicker { key: "{state.generation}" }
        }
        div { class: "session-filter-bar",
            input { r#type: "search", class: "session-search", placeholder: "Search sessions", "aria-label": "Search sessions by name",
                value: "{filter.name_contains}",
                oninput: move |event| {
                    let mut state = ui.write();
                    state.session_filter.name_contains = event.value();
                    state.next_sessions = None;
                    drop(state);
                    frozen_order.set(None);
                    spawn(network::search_sessions(ui));
                },
            }
            crate::session_filter::SessionFilterMenu { onchange: move |_| frozen_order.set(None) }
        }
        if groups.is_empty() {
            if filter.is_empty() { p { class: "muted", "No sessions loaded. Check the connection." } }
            else { p { class: "muted", "No sessions match the current filters." } }
        }
        for group in groups{
            div{key:"{group.probe_id}:{group.working_directory.display()}",class:"folder",
                details{key: if creation_target.as_ref().is_some_and(|target| target.probe == group.probe_id && group.working_directory.as_os_str() == std::ffi::OsStr::new(&target.directory)) { state.creation_revision.to_string() } else { "0".to_string() },open:true,
                    summary{
                        FolderProbe { id: group.probe_id }
                        "{group.working_directory.display()}"
                        if group.busy{span{class:"tab-spinner inline-spinner",role:"img","aria-label":"Session running"}}
                    }
                    for session in group.sessions{
                        if renaming() == Some(session.id) {
                            crate::row_actions::InlineRename { key:"{session.id.0}", class:"session-rename", initial:session.name.clone(), aria_label:"Session name",
                                onsubmit:move |name: String| { renaming.set(None); spawn(network::rename_session(ui, session.id, name)); },
                                oncancel:move |_| renaming.set(None),
                            }
                        } else {
                            button{key:"{session.id.0}",class:if current_session == Some(session.id) {"session current"} else {"session"},title:"{session.name}","aria-current":current_session == Some(session.id),
                                onclick:move |_|{spawn(network::open_session(ui,session.id,false));},
                                ondoubleclick:move |_|{spawn(network::double_click_session(ui,session.id));},
                                oncontextmenu:move |event: MouseEvent| {
                                    event.prevent_default();
                                    event.stop_propagation();
                                    let point = event.client_coordinates();
                                    session_menu.set(Some((session.id, point.x, point.y)));
                                },
                                if session.forked_from.is_some(){"⑂ "}
                                "{session.name}"
                                if session.busy{span{class:"tab-spinner inline-spinner",role:"img","aria-label":"Session running"}}else if state.connection!="Connected"{span{class:"muted"," ?"}}
                            }
                        }
                    }
                    if let Some(target) = creation_target.as_ref().filter(|target| target.probe == group.probe_id && group.working_directory.as_os_str() == std::ffi::OsStr::new(&target.directory)) {
                        crate::creation::InlineSessionName { target: target.clone() }
                    }
                }
                button { class: "folder-add", title: "New session in this folder", "aria-label": "New session in this folder", disabled: state.connection != "Connected" || state.creation_pending,
                    onclick: move |event| { event.prevent_default(); event.stop_propagation(); crate::creation::select_target(&mut ui.write(), crate::creation::CreationTarget { probe: group.probe_id, directory: group.working_directory.to_string_lossy().into_owned() }); }, "+"
                }
            }
        }
        if let Some(target) = creation_target.filter(|_| !target_in_groups) {
            div { class: "folder transient-folder", div { class: "transient-folder-title", FolderProbe { id: target.probe } "{target.directory}" } crate::creation::InlineSessionName { target } }
        }
        if state.next_sessions.is_some(){button{onclick:move |_|{spawn(network::more_sessions(ui));},"Load more sessions"}p{class:"muted","Folder groups may be incomplete until all pages are loaded."}}
        if let Some((id, x, y)) = session_menu() {
            crate::row_actions::RowMenu { x, y,
                items: vec![
                    crate::row_actions::RowMenuItem { label: "Rename", disabled: state.connection != "Connected" },
                    crate::row_actions::RowMenuItem::new("Show details"),
                ],
                onselect: move |index: usize| {
                    session_menu.set(None);
                    if index == 0 { renaming.set(Some(id)); } else { spawn(show_session_details(ui, id)); }
                },
                onclose: move |_| session_menu.set(None),
            }
        }
    }}
}

/// Open a session and switch the sidebar to its details and agents.
async fn show_session_details(mut ui: Signal<Ui>, id: SessionId) {
    network::open_session(ui, id, false).await;
    let mut state = ui.write();
    state.sidebar.expanded_mode = SidebarMode::Details;
    state.sidebar.collapsed = false;
}

pub(crate) fn probe_label(probe: &Probe) -> String {
    probe
        .metadata
        .label
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&probe.metadata.hostname)
        .to_owned()
}

#[cfg(test)]
mod probe_name_tests {
    use super::*;

    #[test]
    fn label_prefers_nonblank_label_then_hostname() {
        let mut probe: Probe = serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "hostname": "host", "os": "linux", "architecture": "x86_64",
            "label": "Workstation", "data_dir": "/data", "host": false,
            "is_active": true, "created_at": "2026-01-01T00:00:00Z",
            "last_connected_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(probe_label(&probe), "Workstation");
        probe.metadata.label = Some("  ".into());
        assert_eq!(probe_label(&probe), "host");
        probe.metadata.label = None;
        assert_eq!(probe_label(&probe), "host");
    }
}

/// Status shown by a probe's dot and in its information dialog.
struct ProbeStatus {
    /// CSS modifier for `.probe-dot`.
    class: &'static str,
    label: &'static str,
    /// Explanation for states that need attention.
    detail: Option<&'static str>,
}

/// Status of a sandbox's container and nested probe.
fn sandbox_status(sandbox: &Sandbox) -> ProbeStatus {
    let (class, label, detail) = match (sandbox.state, sandbox.probe_active) {
        (SandboxState::Running, true) => ("running", "Running", None),
        (SandboxState::Running, false) => (
            "starting",
            "Starting",
            Some("The container is running but its probe has not connected yet."),
        ),
        (SandboxState::Stopped, _) => ("stopped", "Stopped", None),
        (SandboxState::Missing, _) => (
            "missing",
            "Container missing",
            Some("The manager could not find this sandbox's Docker container."),
        ),
        (SandboxState::Unknown, _) => (
            "unknown",
            "Unknown",
            Some("The manager could not report the container state."),
        ),
        (SandboxState::Deleted, _) => (
            "deleted",
            "Deleted",
            Some("The container was removed. Its sessions remain."),
        ),
    };
    ProbeStatus {
        class,
        label,
        detail,
    }
}

/// The `.probe-dot` modifier for a probe, following its sandbox state when it has one.
pub(crate) fn probe_status_class(state: &Ui, id: ProbeId) -> &'static str {
    match state.sandboxes.iter().find(|s| s.probe_id == id) {
        Some(sandbox) => sandbox_status(sandbox).class,
        None => probe_status(state.probes.iter().find(|p| p.metadata.id == id)).class,
    }
}

fn probe_status(probe: Option<&Probe>) -> ProbeStatus {
    let online = probe.is_some_and(|p| p.is_active);
    ProbeStatus {
        class: if online { "online" } else { "offline" },
        label: if online { "Online" } else { "Offline" },
        detail: probe.is_none().then_some("Probe metadata is unavailable."),
    }
}

/// Which sandbox lifecycle changes are currently allowed. All are disabled for
/// ordinary probes, while a request is pending, or while the manager is offline.
#[derive(Clone, Copy, Default)]
struct SandboxActions {
    start: bool,
    stop: bool,
    delete: bool,
}

fn sandbox_actions(sandbox: &Sandbox, manager_online: bool, pending: bool) -> SandboxActions {
    if pending || !manager_online || sandbox.state == SandboxState::Deleted {
        return SandboxActions::default();
    }
    let running = sandbox.state == SandboxState::Running;
    SandboxActions {
        start: !running && sandbox.state != SandboxState::Missing,
        stop: running,
        delete: true,
    }
}

/// A folder's probe, floated to the right of its path. Clicks open the probe
/// rather than toggling the folder.
#[component]
fn FolderProbe(id: ProbeId) -> Element {
    rsx! {
        span { class: "folder-probe",
            onclick: move |event| { event.prevent_default(); event.stop_propagation(); },
            ProbeName { id }
        }
    }
}

#[component]
pub(crate) fn ProbeName(id: ProbeId) -> Element {
    let ui = use_context::<Signal<Ui>>();
    let mut open = use_signal(|| false);
    let mut trigger = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut menu = use_signal(|| None::<(f64, f64)>);
    let mut confirm_delete = use_signal(|| false);
    crate::app::register_modal(open);
    use_ui_subscription(|state| {
        (
            state.probes.clone(),
            state.sandboxes.clone(),
            state.sandbox_pending.clone(),
        )
    });
    let state = ui.peek();
    let probe = state.probes.iter().find(|p| p.metadata.id == id).cloned();
    let sandbox = state.sandboxes.iter().find(|s| s.probe_id == id).cloned();
    let pending = state.sandbox_pending.contains(&id);
    let actions = sandbox
        .as_ref()
        .map(|sandbox| {
            let manager_online = state
                .probes
                .iter()
                .any(|p| p.metadata.id == sandbox.manager_id && p.is_active);
            sandbox_actions(sandbox, manager_online, pending)
        })
        .unwrap_or_default();
    drop(state);
    let change = move |change: SandboxChange| {
        spawn(network::change_sandbox(ui, id, change));
    };
    let is_sandbox = sandbox.is_some();
    let unavailable = if is_sandbox {
        "Unavailable in the current sandbox state"
    } else {
        "Only sandbox probes can be started or stopped"
    };

    let name = probe
        .as_ref()
        .map(probe_label)
        .or_else(|| sandbox.as_ref().map(|s| s.name.clone()))
        .unwrap_or_else(|| "Unknown probe".into());
    let status = match &sandbox {
        Some(sandbox) => sandbox_status(sandbox),
        None => probe_status(probe.as_ref()),
    };
    let ProbeStatus {
        class: status_class,
        label: status_label,
        detail: status_detail,
    } = status;
    let mounts: Vec<String> = sandbox
        .iter()
        .flat_map(|s| &s.mounts)
        .map(|mount| {
            let mode = if mount.writable { "rw" } else { "ro" };
            format!(
                "{} → {} ({mode})",
                mount.host_path.display(),
                mount.container_path.display()
            )
        })
        .collect();

    rsx! {
        button { class: "probe-name", title: "Probe information ({status_label})", onmounted: move |event| trigger.set(Some(event.data())), onclick: move |event| { event.stop_propagation(); open.set(true); },
            oncontextmenu: move |event: MouseEvent| {
                event.prevent_default();
                event.stop_propagation();
                let point = event.client_coordinates();
                menu.set(Some((point.x, point.y)));
            },
            span { class: "probe-dot {status_class}", "aria-hidden": "true" }
            span { class: "probe-name-text", "{name}" }
            if pending { span { class: "tab-spinner inline-spinner", role: "img", "aria-label": "Sandbox request pending" } }
        }
        if let Some((x, y)) = menu() {
            div { class: "row-menu-backdrop", onclick: move |event| { event.stop_propagation(); menu.set(None); }, oncontextmenu: move |event| { event.prevent_default(); event.stop_propagation(); menu.set(None); } }
            div { class: "row-menu", role: "menu", tabindex: "-1",
                style: "left:min({x}px,calc(100vw - 168px));top:min({y}px,calc(100vh - 96px))",
                onclick: move |event| event.stop_propagation(),
                onmounted: move |event| { spawn(async move { let _ = event.data().set_focus(true).await; }); },
                onkeydown: move |event| { if event.key() == Key::Escape { event.prevent_default(); event.stop_propagation(); menu.set(None); } },
                button { r#type: "button", role: "menuitem", disabled: !actions.start, title: if !actions.start { unavailable },
                    onclick: move |_| { menu.set(None); change(SandboxChange::Start); }, "Start" }
                button { r#type: "button", role: "menuitem", disabled: !actions.stop, title: if !actions.stop { unavailable },
                    onclick: move |_| { menu.set(None); change(SandboxChange::Stop); }, "Stop" }
                button { r#type: "button", role: "menuitem", disabled: !actions.delete, title: if !actions.delete { unavailable },
                    onclick: move |_| { menu.set(None); confirm_delete.set(true); open.set(true); }, "Delete…" }
            }
        }
        if open() {
            div { class: "modal-backdrop", onclick: move |event| { event.stop_propagation(); open.set(false); confirm_delete.set(false); if let Some(node) = trigger() { spawn(async move { let _ = node.set_focus(true).await; }); } },
                section { class: "settings probe-info", role: "dialog", "aria-modal": "true", "aria-label": "Probe information", tabindex: "-1",
                    onclick: move |event| event.stop_propagation(),
                    onmounted: move |event| { spawn(async move { let _ = event.data().set_focus(true).await; }); },
                    onkeydown: move |event| { if event.key() == Key::Escape { event.prevent_default(); event.stop_propagation(); open.set(false); confirm_delete.set(false); if let Some(node) = trigger() { spawn(async move { let _ = node.set_focus(true).await; }); } } },
                    crate::modal::ModalHeader { title: "Probe information", close_label: "Close probe information", onclose: move |_| { open.set(false); confirm_delete.set(false); if let Some(node) = trigger() { spawn(async move { let _ = node.set_focus(true).await; }); } } }
                    dl { class: "info-grid",
                        dt { "Name" } dd { "{name}" }
                        dt { "UUID" } dd { "{id}" }
                        dt { "Status" } dd { span { class: "probe-status", span { class: "probe-dot {status_class}", "aria-hidden": "true" } "{status_label}" } }
                        if let Some(detail) = status_detail { dt { class: "info-detail", "Details" } dd { class: "probe-status-detail {status_class}", "{detail}" } }
                        if let Some(sandbox) = sandbox {
                            dt { "Kind" } dd { "Sandbox container" }
                            dt { "Manager" } dd { ProbeName { id: sandbox.manager_id } }
                            dt { "Image" } dd { "{sandbox.image}" }
                            dt { "Mounts" } dd { if mounts.is_empty() { "None" } else { for mount in mounts { div { "{mount}" } } } }
                            dt { "Created" } dd { "{sandbox.created_at}" }
                        }
                        if let Some(probe) = probe {
                            dt { "Hostname" } dd { "{probe.metadata.hostname}" }
                            dt { "Operating system" } dd { "{probe.metadata.os}" }
                            dt { "Architecture" } dd { "{probe.metadata.architecture}" }
                            dt { "Data directory" } dd { "{probe.metadata.data_dir.display()}" }
                            dt { "Home directory" } dd { "{probe.metadata.home_dir.as_deref().unwrap_or(\"Unknown\")}" }
                            dt { "Host probe" } dd { if probe.metadata.host { "Yes" } else { "No" } }
                            dt { "Sandboxes" } dd { if probe.metadata.sandboxes { "Supported" } else { "Not supported" } }
                            dt { "First registered" } dd { "{probe.created_at}" }
                            dt { "Last connected" } dd { "{probe.last_connected_at}" }
                        }
                    }
                    if is_sandbox {
                        div { class: "modal-actions",
                            if pending { span { class: "tab-spinner inline-spinner", role: "img", "aria-label": "Sandbox request pending" } }
                            if confirm_delete() {
                                button { r#type: "button", onclick: move |_| confirm_delete.set(false), "Cancel" }
                                button { r#type: "button", class: "danger", disabled: !actions.delete, onclick: move |_| { confirm_delete.set(false); open.set(false); change(SandboxChange::Delete); }, "Confirm delete" }
                            } else {
                                button { r#type: "button", class: "danger", disabled: !actions.delete, onclick: move |_| confirm_delete.set(true), "Delete" }
                                button { r#type: "button", disabled: !actions.stop, onclick: move |_| change(SandboxChange::Stop), "Stop" }
                                button { r#type: "button", disabled: !actions.start, onclick: move |_| change(SandboxChange::Start), "Start" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Details() -> Element {
    let mut ui = use_context::<Signal<Ui>>();
    let mut agent_menu = use_signal(|| None::<(TranscriptTarget, f64, f64)>);
    let mut info = use_signal(|| None::<TranscriptTarget>);
    use_ui_subscription(|state| {
        (
            state.workspace.active_tab().map(|tab| tab.target),
            state.sessions.clone(),
            state.agents.clone(),
            state.settings.preferences.show_hidden_agents,
            state.models.clone(),
        )
    });
    let state = ui.peek();
    let Some(tab) = state.workspace.active_tab() else {
        return rsx! {div{class:"sessions-heading",h2{"Current session"}}p{class:"muted","Select a session or agent tab."}};
    };
    let target = tab.target;
    let Some(session) = state.sessions.iter().find(|s| s.id == target.session_id) else {
        return rsx! {div{class:"sessions-heading",h2{"Session {target.session_id.0}"}}p{class:"muted","Restored tab; waiting for session metadata."}};
    };
    let agents = state
        .agents
        .get(&target.session_id)
        .cloned()
        .unwrap_or_default();
    let tree = agent_tree(&agents, state.settings.preferences.show_hidden_agents);
    // A fork's parent may be outside the loaded session list.
    let parent = session.forked_from.map(|id| {
        let name = state
            .sessions
            .iter()
            .find(|candidate| candidate.id == id)
            .map(|candidate| candidate.name.clone())
            .unwrap_or_else(|| format!("Session {}", id.0));
        (id, name)
    });
    rsx! {
        div{class:"sessions-heading", h2{"Current session"}}
        strong{class:"details-session-name","{session.name}"}
        dl{class:"details-grid",
            if let Some((parent, parent_name)) = parent {
                dt{"Forked from"}
                dd{
                    button{class:"text-link",title:"Open parent session",
                        onclick:move |_|{spawn(network::open_session_by_id(ui,parent));},
                        "{parent_name}"
                    }
                }
            }
            dt{"Working directory"}dd{"{session.working_directory.display()}"}
            dt{"Probe"}dd{ProbeName{id:session.probe_id}}
            dt{"Project"}dd{if let Some(project) = &session.project_id { "{project}" } else { "Global" }}
            dt{"Message board"}
            dd{
                button{class:"text-link",title:"Open this session's message board",
                    onclick:move |_|ui.write().open_board(target),
                    "Open board"
                }
            }
            dt{"Default model"}
            dd{title:"{session.model_config.model.provider.as_str()}/{session.model_config.model.api_name}",
                crate::composer::ModelEffort{
                    model:client_shared::model_display_name(&state.models,&session.model_config.model),
                    effort:session.model_config.effort,
                }
            }
        }
        section{class:"details-agents",
            div{class:"details-agents-heading",
                h2{"Agents"}
                button{class:"details-toggle", "aria-pressed":state.settings.preferences.show_hidden_agents,
                    onclick:move |_|{let show=ui.read().settings.preferences.show_hidden_agents;ui.write().settings.preferences.show_hidden_agents= !show;},
                    if state.settings.preferences.show_hidden_agents{"Hide internal"}else{"Show internal"}
                }
            }
            for row in tree{
                {
                    let agent = TranscriptTarget{session_id:target.session_id,agent_id:row.agent.id};
                        rsx! {
                            button{key:"{agent.agent_id.0}",class:if agent == target {"agent current"} else {"agent"},"aria-current":agent == target,style:"padding-left:{8+row.depth*14}px",disabled:row.context_only,
                                onclick:move |_|ui.write().open(agent,false),
                                oncontextmenu:move |event: MouseEvent| {
                                    event.prevent_default();
                                    event.stop_propagation();
                                    let point = event.client_coordinates();
                                    agent_menu.set(Some((agent, point.x, point.y)));
                                },
                                span{class:"agent-name","{row.agent.name}" if row.context_only{" (hidden ancestor)"}}
                                if row.agent.state == AgentState::Running { span{class:"tab-spinner",role:"img","aria-label":"Agent running"} }
                            }
                        }
                }
            }
        }
        if let Some((agent, x, y)) = agent_menu() {
            crate::row_actions::RowMenu { x, y,
                items: vec![crate::row_actions::RowMenuItem::new("Info")],
                onselect: move |_| {
                    agent_menu.set(None);
                    info.set(Some(agent));
                },
                onclose: move |_| agent_menu.set(None),
            }
        }
        if let Some(agent) = info() {
            crate::agent_info::AgentInfo { key:"{agent.session_id.0}:{agent.agent_id.0}", target: agent, onclose: move |_| info.set(None) }
        }
    }
}

#[component]
pub fn Layout(node: SplitNode, path: Vec<bool>) -> Element {
    let mut ui = use_context::<Signal<Ui>>();
    let split_id = format!(
        "psa-split-{}",
        path.iter()
            .map(|side| if *side { '1' } else { '0' })
            .collect::<String>()
    );
    match node {
        SplitNode::Group(group) => rsx! {Pane{group}},
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let vertical = axis == SplitAxis::Vertical;
            let mut first_path = path.clone();
            first_path.push(false);
            let mut second_path = path.clone();
            second_path.push(true);
            rsx! {div{id:split_id.clone(),class:if vertical{"split vertical"}else{"split"},
                div{class:"branch",style:"flex:{ratio};",Layout{node:*first,path:first_path}}
                crate::interaction::SplitDivider {
                    split_id:split_id.clone(), path: path.clone(), axis, ratio: f64::from(ratio),
                    oncommit: move |value| set_ratio(&mut ui.write().workspace.root, &path, value as f32),
                }
                div{class:"branch",style:"flex:{1.0-ratio};",Layout{node:*second,path:second_path}}
            }}
        }
    }
}

#[cfg(test)]
pub(crate) fn drag_ratio(coordinate: f64, origin: f64, size: f64) -> Option<f32> {
    if !coordinate.is_finite() || !origin.is_finite() || !size.is_finite() || size <= 0.0 {
        return None;
    }
    Some(((coordinate - origin) / size).clamp(0.1, 0.9) as f32)
}
fn set_ratio(node: &mut SplitNode, path: &[bool], ratio: f32) {
    if let SplitNode::Split {
        ratio: current,
        first,
        second,
        ..
    } = node
    {
        if let Some((side, tail)) = path.split_first() {
            set_ratio(if *side { second } else { first }, tail, ratio);
        } else {
            *current = ratio.clamp(0.1, 0.9);
        }
    }
}

#[component]
fn Pane(group: TabGroup) -> Element {
    let mut ui = use_context::<Signal<Ui>>();
    use_ui_subscription(|state| {
        (
            state.workspace.focused_group,
            state.sessions.clone(),
            state.agents.clone(),
            state.connection.clone(),
            state.transcript_status.clone(),
        )
    });
    let state = ui.peek();
    let focused = state.workspace.focused_group == group.id;
    let active = group
        .tabs
        .iter()
        .find(|t| Some(t.id) == group.active)
        .cloned();
    rsx! {section{class:if focused{"pane focused"}else{"pane"}, "data-pane-id":"{group.id.0}",
        onmousedown:move |_|{if ui.peek().workspace.focused_group != group.id { ui.write().workspace.focused_group=group.id; }},
        onfocusin:move |_|{if ui.peek().workspace.focused_group != group.id { ui.write().workspace.focused_group=group.id; }},
        div{class:"tabs",
            for tab in group.tabs.iter().cloned(){
                // Dragging is handled in the browser by tab_drag.js.
                div{key:"{tab.id.0}",class:format!("tab {} {}",if Some(tab.id)==group.active{"active"}else{""},if tab.preview{"preview"}else{""}),"data-tab-id":"{tab.id.0}",
                    button{class:"title",onclick:move |_|{ui.write().workspace.focus(tab.id);if tab.target.agent_id != crate::app::DRAFT_ROOT { ui.write().last_agents.insert(tab.target.session_id,tab.target.agent_id); } crate::app::request_composer_focus(ui);},ondoubleclick:move |_|ui.write().workspace.promote(tab.id),
                        "{tab_label(&state,&tab)}"
                    }
                    if tab_is_running(&state, tab.target) { span { class:"tab-spinner", role:"img", "aria-label":"Agent running" } }
                    button{class:"close",title:"Close tab",onclick:move |_|{ui.write().workspace.close(tab.id);},"×"}
                }
            }
            div{class:"tab-actions",
                button{title:"Split horizontally","aria-label":"Split horizontally",onclick:move |_|{ui.write().workspace.split(group.id,SplitAxis::Horizontal);},span{class:"split-icon","aria-hidden":"true"}}
                button{title:"Split vertically","aria-label":"Split vertically",onclick:move |_|{ui.write().workspace.split(group.id,SplitAxis::Vertical);},span{class:"split-icon split-icon-vertical","aria-hidden":"true"}}
            }
        }
        for tab in group.tabs.iter().cloned(){div{key:"{tab.id.0}","data-view-id":"{tab.id.0}","data-active":if Some(tab.id)==group.active{"true"}else{"false"},style:if Some(tab.id)==group.active{"display:flex;flex-direction:column;flex:1;min-height:0;"}else{"display:none;"},
            match tab.kind {
                TabKind::Transcript => rsx!{TranscriptView{key:"{tab.id.0}:{tab.target.session_id.0}:{tab.target.agent_id.0}",active:Some(tab.id)==group.active,tab:tab.clone()}},
                TabKind::Context { turn } => rsx!{crate::context_view::ContextView{key:"{tab.id.0}:{tab.target.session_id.0}:{tab.target.agent_id.0}",target:tab.target,turn}},
                TabKind::Board => rsx!{crate::board_view::BoardView{key:"{tab.id.0}:{tab.target.session_id.0}",target:tab.target}},
            }
        }}
        if active.is_none(){div{class:"empty","Select an agent to open a preview here."}}
    }}
}
/// Edge of a pane that a dropped tab splits off into a new pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DropEdge {
    Left,
    Right,
    Top,
    Bottom,
}

/// A completed tab drag reported by tab_drag.js.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum TabDrop {
    /// Dropped on a tab bar, between existing tabs.
    Insert { view: u64, pane: u64, slot: usize },
    /// Dropped on another pane's body: appended to its tab bar.
    Join { view: u64, pane: u64 },
    /// Dropped near a pane's edge: split into a new pane on that side.
    Split {
        view: u64,
        pane: u64,
        edge: DropEdge,
    },
}

pub(crate) fn apply_tab_drop(workspace: &mut Workspace, drop: TabDrop) {
    match drop {
        TabDrop::Insert { view, pane, slot } => {
            workspace.move_tab_to_slot(ViewId(view), GroupId(pane), slot);
        }
        TabDrop::Join { view, pane } => {
            workspace.move_tab(ViewId(view), GroupId(pane), usize::MAX);
        }
        TabDrop::Split { view, pane, edge } => {
            let (axis, before) = match edge {
                DropEdge::Left => (SplitAxis::Horizontal, true),
                DropEdge::Right => (SplitAxis::Horizontal, false),
                DropEdge::Top => (SplitAxis::Vertical, true),
                DropEdge::Bottom => (SplitAxis::Vertical, false),
            };
            move_to_split(workspace, ViewId(view), GroupId(pane), axis, before);
        }
    }
}

pub(crate) fn move_to_split(
    workspace: &mut Workspace,
    view: ViewId,
    group: GroupId,
    axis: SplitAxis,
    before: bool,
) {
    if !workspace
        .groups()
        .iter()
        .any(|group| group.tabs.iter().any(|tab| tab.id == view))
    {
        return;
    }
    let Some(new) = workspace.split(group, axis) else {
        return;
    };
    if before {
        fn place_first(node: &mut SplitNode, new: GroupId) -> bool {
            let SplitNode::Split { first, second, .. } = node else {
                return false;
            };
            if matches!(second.as_ref(), SplitNode::Group(group) if group.id == new) {
                std::mem::swap(first, second);
                return true;
            }
            place_first(first, new) || place_first(second, new)
        }
        place_first(&mut workspace.root, new);
    }
    workspace.move_tab(view, new, 0);
}

fn tab_is_running(state: &Ui, target: TranscriptTarget) -> bool {
    target.agent_id != crate::app::DRAFT_ROOT
        && state.connection == "Connected"
        && state
            .transcript_status
            .get(&target)
            .is_some_and(|status| status == "Live")
        && state.agents.get(&target.session_id).is_some_and(|agents| {
            agents
                .iter()
                .any(|agent| agent.id == target.agent_id && agent.state == AgentState::Running)
        })
}

fn tab_label(state: &Ui, tab: &Tab) -> String {
    match tab.kind {
        TabKind::Transcript => tab_title(state, tab.target),
        TabKind::Context { .. } => format!("{} · context", tab_title(state, tab.target)),
        TabKind::Board => format!("{} · board", session_title(state, tab.target.session_id)),
    }
}

fn session_title(state: &Ui, session: SessionId) -> String {
    state
        .sessions
        .iter()
        .find(|s| s.id == session)
        .map(|s| s.name.clone())
        .unwrap_or_else(|| format!("Session {}", session.0))
}

fn tab_title(state: &Ui, target: TranscriptTarget) -> String {
    let session = session_title(state, target.session_id);
    if target.agent_id == crate::app::DRAFT_ROOT {
        return format!("{session} · Root");
    }
    let agent = state
        .agents
        .get(&target.session_id)
        .and_then(|a| a.iter().find(|a| a.id == target.agent_id))
        .map(|a| a.name.clone())
        .unwrap_or_else(|| format!("Agent {}", target.agent_id.0));
    format!("{session} · {agent}")
}

#[component]
pub fn Settings() -> Element {
    let mut ui = use_context::<Signal<Ui>>();
    use_ui_subscription(|state| {
        (
            state.settings.clone(),
            state.error.clone(),
            state.generation,
            state.settings_tab.clone(),
        )
    });
    let state = ui.peek();
    let profile_id = state.settings.active_profile_id.clone();
    let tab = state.settings_tab.clone();
    rsx! {div{class:"modal-backdrop",onclick:move |event|{event.stop_propagation();ui.write().settings_open=false;},section{class:"settings settings-dialog",role:"dialog","aria-modal":"true","aria-label":"Settings",tabindex:"-1",onclick:move |event|event.stop_propagation(),
        onmounted:move |event| { spawn(async move { let _ = event.data().set_focus(true).await; }); },
        onkeydown:move |event| { if event.key() == Key::Escape { event.prevent_default(); event.stop_propagation(); ui.write().settings_open=false; } },
        crate::modal::ModalHeader{title:"Settings",close_label:"Close settings",onclose:move |_|ui.write().settings_open=false}
        if let Some(error) = &state.error {
            div { class:"settings-error error", role:"alert", "{error}" button { onclick:move |_|ui.write().error=None, "Dismiss" } }
        }
        div { class:"settings-layout",
        nav { class:"settings-nav", "aria-label":"Settings sections",
            button { class:if tab == "profiles" { "active" } else { "" }, "aria-current":if tab == "profiles" { "page" } else { "false" }, onclick:move |_|ui.write().settings_tab="profiles".into(), "Profiles" }
            button { class:if tab == "providers" { "active" } else { "" }, "aria-current":if tab == "providers" { "page" } else { "false" }, onclick:move |_|ui.write().settings_tab="providers".into(), "Providers" }
            button { class:if tab == "secrets" { "active" } else { "" }, "aria-current":if tab == "secrets" { "page" } else { "false" }, onclick:move |_|ui.write().settings_tab="secrets".into(), "Secrets" }
            button { class:if tab == "models" { "active" } else { "" }, "aria-current":if tab == "models" { "page" } else { "false" }, onclick:move |_|ui.write().settings_tab="models".into(), "Model favorites" }
            button { class:if tab == "decision-models" { "active" } else { "" }, "aria-current":if tab == "decision-models" { "page" } else { "false" }, onclick:move |_|ui.write().settings_tab="decision-models".into(), "Decision model favorites" }
            button { class:if tab == "appearance" { "active" } else { "" }, "aria-current":if tab == "appearance" { "page" } else { "false" }, onclick:move |_|ui.write().settings_tab="appearance".into(), "Appearance" }
            button { class:if tab == "keybinds" { "active" } else { "" }, "aria-current":if tab == "keybinds" { "page" } else { "false" }, onclick:move |_|ui.write().settings_tab="keybinds".into(), "Keybinds" }
            button { class:if tab == "commands" { "active" } else { "" }, "aria-current":if tab == "commands" { "page" } else { "false" }, onclick:move |_|ui.write().settings_tab="commands".into(), "Commands" }
        }
        // A keyed list makes Dioxus replace the scrolling element when the tab changes.
        for active_tab in [tab.clone()] {
        div { key:"{active_tab}", class:if active_tab == "models" || active_tab == "decision-models" { "settings-content models-settings" } else { "settings-content" },
        if tab == "profiles" { ProfileSettings { key:"{profile_id}" } }
        if tab == "providers" { ProviderSettings { key:"{profile_id}" } }
        if tab == "secrets" { crate::secret_settings::SecretSettings { key:"{profile_id}" } }
        if tab == "models" { ModelFavorites { kind:ModelKind::Chat } }
        if tab == "decision-models" { ModelFavorites { kind:ModelKind::Decision } }
        if tab == "keybinds" { KeybindSettings {} }
        if tab == "commands" { CommandSettings {} }
        if tab == "appearance" {
            h3{"Appearance"}
            label{r#for:"reasoning-display","Reasoning"}
            select{id:"reasoning-display",value:format!("{:?}",state.settings.preferences.reasoning_display),onchange:move |e|{
                ui.write().settings.preferences.reasoning_display=match e.value().as_str(){
                    "Hidden"=>client_shared::ReasoningDisplay::Hidden,
                    "Shown"=>client_shared::ReasoningDisplay::Shown,
                    _=>client_shared::ReasoningDisplay::Collapsed,
                };
            },option{value:"Hidden","Hidden"}option{value:"Collapsed","Collapsed"}option{value:"Shown","Shown"}}
            label{r#for:"turn-dividers","Dividers between model turns"}
            select{id:"turn-dividers",value:format!("{:?}",state.settings.preferences.turn_dividers),onchange:move |e|{
                ui.write().settings.preferences.turn_dividers=match e.value().as_str(){
                    "Hidden"=>client_shared::TurnDividerDisplay::Hidden,
                    "Line"=>client_shared::TurnDividerDisplay::Line,
                    _=>client_shared::TurnDividerDisplay::Labeled,
                };
            },option{value:"Labeled","Divider with labels"}option{value:"Line","Divider without labels"}option{value:"Hidden","Hidden"}}
            label{r#for:"log-level","Harness logs"}
            select{id:"log-level",value:format!("{:?}",state.settings.preferences.log_level),onchange:move |e|{
                ui.write().settings.preferences.log_level=match e.value().as_str(){
                    "Hidden"=>client_shared::TranscriptLogLevel::Hidden,
                    "Info"=>client_shared::TranscriptLogLevel::Info,
                    _=>client_shared::TranscriptLogLevel::Error,
                };
            },option{value:"Info","Info and errors"}option{value:"Error","Errors only"}option{value:"Hidden","None"}}
            label{input{r#type:"checkbox",checked:state.settings.preferences.show_harness_messages,onchange:move |e|ui.write().settings.preferences.show_harness_messages=e.checked()},"Show harness messages (goal reminders and other nudges)"}
            label{input{r#type:"checkbox",checked:state.settings.preferences.hide_text_recorded_results,onchange:move |e|ui.write().settings.preferences.hide_text_recorded_results=e.checked()},"Hide text recorded results"}
            label{input{r#type:"checkbox",checked:state.settings.preferences.hide_agent_statuses,onchange:move |e|ui.write().settings.preferences.hide_agent_statuses=e.checked()},"Hide agent statuses (interrupted always shown)"}
            label{input{r#type:"checkbox",checked:state.settings.preferences.double_click_session_opens_details,onchange:move |e|ui.write().settings.preferences.double_click_session_opens_details=e.checked()},"Open current session details when double-clicking a session"}
            label{r#for:"transcript-font-size","Transcript font size"}
            crate::interaction::RangeInput {
                id:"transcript-font-size", aria_label:"Transcript font size", min:11.0, max:22.0,
                value:f64::from(state.settings.preferences.transcript_font_size),
                preview_property:Some("--psa-transcript-font-size".to_string()), preview_unit:"px",
                oncommit:move |size: f64| {
                    let size = size.round().clamp(11.0, 22.0) as u16;
                    if ui.peek().settings.preferences.transcript_font_size != size { ui.write().settings.preferences.transcript_font_size=size; }
                },
            }
            label{r#for:"conversation-max-width","Conversation and composer max width (characters): {state.settings.preferences.conversation_max_width_ch}"}
            crate::interaction::RangeInput {
                id:"conversation-max-width", aria_label:"Conversation and composer max width", min:40.0, max:160.0,
                value:f64::from(state.settings.preferences.conversation_max_width_ch),
                preview_property:Some("--psa-conversation-width".to_string()), preview_unit:"rch",
                oncommit:move |width: f64| {
                    let width = width.round().clamp(40.0, 160.0) as u16;
                    if ui.peek().settings.preferences.conversation_max_width_ch != width { ui.write().settings.preferences.conversation_max_width_ch=width; }
                },
            }
        }
        }
        }
        }
    }}}
}

/// Server-wide pins for one kind of catalog model, favorites first.
#[component]
fn ModelFavorites(kind: ModelKind) -> Element {
    let ui = use_context::<Signal<Ui>>();
    use_ui_subscription(move |state| match kind {
        ModelKind::Chat => state.models.clone(),
        ModelKind::Decision => state.decision_models.clone(),
    });
    let mut filter = use_signal(String::new);
    let mut refreshing = use_signal(|| false);
    let (title, filter_label, empty) = match kind {
        ModelKind::Chat => (
            "Model favorites",
            "Filter model favorites",
            "No chat models in the catalog.",
        ),
        ModelKind::Decision => (
            "Decision model favorites",
            "Filter decision model favorites",
            "No decision models in the catalog.",
        ),
    };

    let needle = filter().to_lowercase();
    let state = ui.peek();
    let catalog = match kind {
        ModelKind::Chat => &state.models,
        ModelKind::Decision => &state.decision_models,
    };
    let catalog_is_empty = catalog.is_empty();
    let mut models: Vec<_> = catalog
        .iter()
        .filter(|model| {
            model.name.to_lowercase().contains(&needle)
                || model.model.api_name.to_lowercase().contains(&needle)
        })
        .cloned()
        .collect();
    models.sort_by_key(|model| !model.pinned);
    let favorite_count = models.iter().take_while(|model| model.pinned).count();
    let show_divider = favorite_count > 0 && favorite_count < models.len();

    rsx! {
        h3{"{title}"}p{class:"muted","Pins are stored on this server and shared with its other clients."}
        div{class:"model-filter-bar",
            crate::input::BrowserInput { placeholder:"Filter models", initial_value:filter(), onedit:move |snapshot: crate::input::InputSnapshot| { if *filter.peek() != snapshot.text { filter.set(snapshot.text); } }, aria_label:filter_label }
            button{
                disabled:refreshing(),
                title:"Refetch the model catalog from its providers",
                onclick:move |_|{
                    refreshing.set(true);
                    spawn(async move {
                        network::resync_models(ui).await;
                        refreshing.set(false);
                    });
                },
                if refreshing() { "Refreshing…" } else { "Refresh" }
            }
        }
        if catalog_is_empty { p{class:"muted","{empty}"} }
        div{class:"models",for (index, model) in models.iter().cloned().enumerate(){
            if show_divider && index == favorite_count { div { class:"favorites-divider", role:"separator" } }
            div{class:"model-row",
                div{strong{"{model.name}"}div{class:"muted","{model.model.provider.as_str()}/{model.model.api_name}"}}
                button{"aria-label":if model.pinned{"Unpin model"}else{"Pin model"},onclick:move |_|{spawn(network::pin_model(ui,model.clone()));},if model.pinned{"★"}else{"☆"}}
            }
        }}
    }
}

/// Every slash command the GUI offers, with its arguments; `/help` opens this.
#[component]
fn CommandSettings() -> Element {
    let commands = client_shared::COMMANDS
        .iter()
        .filter(|command| command.supports(client_shared::Frontend::Gui));
    rsx! {
        div { class:"keybinds",
            h3 { "Commands" }
            p { class:"muted", "Type these in the composer. Tab completes a command or option; start with // to send a slash as text." }
            dl { class:"keybind-list",
                for command in commands {
                    div { class:"keybind-row", dt { kbd { "{command.usage()}" } } dd { "{command.description}" } }
                }
            }
        }
    }
}

#[component]
fn KeybindSettings() -> Element {
    let sections: &[(&str, &[(&str, &str)])] = &[
        (
            "Workspace",
            &[
                ("Ctrl + W", "Close the active tab or empty pane"),
                ("Alt + 1–9", "Focus a tab by position in the active group"),
                ("Alt + Arrow keys", "Focus the neighboring workspace group"),
                (
                    "Arrow keys",
                    "Resize a focused split divider along its axis",
                ),
            ],
        ),
        (
            "Composer",
            &[
                (
                    "Enter",
                    "Send a message or run a command when the command menu is closed",
                ),
                ("Shift + Enter", "Insert a new line"),
                ("Ctrl + End", "Follow latest activity in the focused pane"),
                (
                    "Escape",
                    "Interrupt the agent when the command menu is closed (existing agent only)",
                ),
                ("Arrow Up / Down", "Navigate the open command menu"),
                ("Enter", "Select the highlighted command or option"),
                ("Tab", "Complete the highlighted command or option"),
                ("Escape", "Dismiss the command menu"),
            ],
        ),
        (
            "Dialogs and session creation",
            &[
                (
                    "Escape",
                    "Close Settings, agent information, or the directory picker",
                ),
                (
                    "Enter",
                    "Browse the entered absolute path in the directory picker",
                ),
                ("Enter", "Create a session from the session name field"),
                (
                    "Escape",
                    "Cancel session naming when creation is not pending",
                ),
            ],
        ),
    ];
    rsx! {
        div { class:"keybinds",
            h3 { "Keybinds" }
            p { class:"muted", "Application shortcuts are read-only. Workspace shortcuts are inactive while a dialog is open." }
            for (heading, shortcuts) in sections.iter() {
                section {
                    h4 { "{heading}" }
                    dl { class:"keybind-list",
                        for (keys, description) in shortcuts.iter() {
                            div { class:"keybind-row", dt { kbd { "{keys}" } } dd { "{description}" } }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ProfileSettings() -> Element {
    let mut ui = use_context::<Signal<Ui>>();
    let bootstrap = use_context::<crate::GuiBootstrap>();
    use_ui_subscription(|state| state.settings.clone());
    let state = ui.peek();
    let profile = state.settings.active_profile().clone();
    let profiles = state.settings.profiles.clone();
    let mut name = use_signal(|| profile.name.clone());
    let mut url = use_signal(|| profile.connection.api_url.clone());
    let mut key = use_signal(|| profile.connection.client_key.clone());
    let mut status = use_signal(|| None::<LocalServerStatus>);
    let mut pending = use_signal(|| false);
    let mut confirm = use_signal(|| None::<&'static str>);
    let mut delete_profile = use_signal(|| None::<String>);
    let platform = bootstrap.platform.clone();
    let generation = use_memo(move || ui.read().generation);
    use_effect(move || {
        let _ = generation();
        let platform = platform.clone();
        spawn(async move {
            match platform.local_server_status().await {
                Ok(value) => status.set(Some(value)),
                Err(_) => status.set(None),
            }
        });
    });
    let refresh_platform = bootstrap.platform.clone();
    let action_platform = bootstrap.platform.clone();
    let run_action = move |action: &'static str| {
        let platform = action_platform.clone();
        pending.set(true);
        confirm.set(None);
        spawn(async move {
            let result = match action {
                "start" => platform.local_server_start().await,
                "restart" => platform.local_server_restart().await,
                _ => platform.local_server_stop().await,
            };
            match result {
                Ok(value) => {
                    if let LocalServerStatus::Running { connection } = &value {
                        let current = ui.read().settings.active_profile_id == LOCAL_PROFILE_ID;
                        if current {
                            ui.write().change_connection(
                                connection.api_url.clone(),
                                connection.client_key.clone(),
                            );
                            ui.write().settings_open = true;
                        } else if let Some(local) = ui
                            .write()
                            .settings
                            .profiles
                            .iter_mut()
                            .find(|p| p.id == LOCAL_PROFILE_ID)
                        {
                            local.connection = connection.clone();
                        }
                    }
                    status.set(Some(value));
                }
                Err(error) => ui.write().error = Some(error),
            }
            pending.set(false);
        });
    };
    rsx! {
        h3 { "Connection profiles" }
        div { class:"profile-list",
        for item in profiles {
            { let is_active = item.id == profile.id;
              let is_local = item.id == LOCAL_PROFILE_ID;
              let id = item.id.clone();
              let delete_id = item.id.clone();
              let confirm_id = item.id.clone();
              let refresh_platform = refresh_platform.clone();
              let mut run_start = run_action.clone();
              let mut run_confirm = run_action.clone();
              rsx! {
            article { class:if is_active { "profile-card active" } else { "profile-card" },
                div { class:"profile-card-heading",
                    div { strong { "{item.name}" } div { class:"muted", if is_local { "Local server" } else { "Remote server" } } }
                    button { class:if is_active { "profile-select selected" } else { "profile-select" }, disabled:is_active, "aria-label":if is_active { format!("{} selected", item.name) } else { format!("Select {}", item.name) }, onclick:move |_|ui.write().select_profile(id.clone()), if is_active { "Selected" } else { "Select" } }
                }
        if !is_local {
            button { class:"profile-delete", "aria-label":format!("Delete {}", item.name), onclick:move |_|delete_profile.set(Some(delete_id.clone())), "Delete profile" }
            if delete_profile.read().as_deref() == Some(item.id.as_str()) {
                div { class:"local-server-confirm", role:"alert", p { "Delete {item.name}?" }
                    button { onclick:move |_| {
                        if ui.read().settings.active_profile_id == confirm_id {
                            ui.write().select_profile(LOCAL_PROFILE_ID.into());
                        }
                        ui.write().settings.remove_profile(&confirm_id);
                        delete_profile.set(None);
                    }, "Confirm delete" }
                    button { onclick:move |_|delete_profile.set(None), "Cancel" }
                }
            }
        }
        if is_local {
            div { class:"local-server-status",
            p { role:"status", "Status: " match status.read().as_ref() { Some(LocalServerStatus::Stopped) => "Stopped", Some(LocalServerStatus::Running { .. }) => "Running", None => "Unavailable" } }
            button { disabled:pending(), onclick:move |_| {
                let platform = refresh_platform.clone();
                spawn(async move { match platform.local_server_status().await {
                    Ok(value) => status.set(Some(value)),
                    Err(error) => ui.write().error = Some(error),
                }});
            }, "Refresh status" }
            }
            div { class:"local-server-actions",
            button { disabled:pending() || matches!(status(), Some(LocalServerStatus::Running { .. })), onclick:move |_|run_start("start"), "Start" }
            button { disabled:pending() || !matches!(status(), Some(LocalServerStatus::Running { .. })), onclick:move |_|confirm.set(Some("restart")), "Restart" }
            button { disabled:pending() || !matches!(status(), Some(LocalServerStatus::Running { .. })), onclick:move |_|confirm.set(Some("stop")), "Stop" }
            }
            if let Some(action) = confirm() {
                div { class:"local-server-confirm", role:"alert", p { "{action} the local server? Active work may be interrupted." }
                    button { onclick:move |_|run_confirm(action), "Confirm" }
                    button { onclick:move |_|confirm.set(None), "Cancel" }
                }
            }
        } else if is_active {
            form { onsubmit:move |event: FormEvent| {
                event.prevent_default(); event.stop_propagation();
                let Some(profile_name) = form_text(&event, "profile-name") else { return; };
                let Some(api_url) = form_text(&event, "api-url") else { return; };
                let Some(client_key) = form_text(&event, "api-key") else { return; };
                if profile_name.trim().is_empty() || Client::new(&api_url,&client_key).is_err() { ui.write().error=Some("Enter a profile name and valid API URL and client key".into()); return; }
                let mut state = ui.write();
                state.settings.active_profile_mut().name = profile_name;
                state.change_connection(api_url,client_key);
                state.settings_open = true;
            },
            label { r#for:"profile-name", "Profile name" } crate::input::BrowserInput { id:"profile-name", name:"profile-name", aria_label:"Profile name", initial_value:name(), onedit:move |snapshot: crate::input::InputSnapshot| { if *name.peek() != snapshot.text { name.set(snapshot.text); } } }
            label{r#for:"api-url","API URL"}crate::input::BrowserInput { id:"api-url", name:"api-url", aria_label:"API URL", initial_value:url(), onedit:move |snapshot: crate::input::InputSnapshot| { if *url.peek() != snapshot.text { url.set(snapshot.text); } } }
            label{r#for:"api-key","API client key"}crate::input::BrowserInput { id:"api-key", name:"api-key", aria_label:"API client key", r#type:"password", initial_value:key(), onedit:move |snapshot: crate::input::InputSnapshot| { if *key.peek() != snapshot.text { key.set(snapshot.text); } } }
            p{class:"muted","Saved in desktop.toml as plaintext with owner-only permissions where supported. Provider credentials are never stored here."}
            button{class:"primary",r#type:"submit","Save connection and reconnect"}
            }
        }
            }
              }
            }
        }
        button { class:"profile-add", onclick:move |_| {
            let profile = ConnectionProfile::new_remote("New remote", ConnectionSettings::default());
            let id = profile.id.clone();
            ui.write().settings.profiles.push(profile);
            ui.write().select_profile(id);
        }, "＋ Add remote profile" }
        }
    }
}

pub(crate) fn form_text(event: &FormEvent, name: &str) -> Option<String> {
    match event.get_first(name)? {
        dioxus::html::FormValue::Text(text) => Some(text),
        dioxus::html::FormValue::File(_) => None,
    }
}

#[component]
fn ProviderSettings() -> Element {
    let ui = use_context::<Signal<Ui>>();
    let mut providers = use_signal(Vec::<ProviderInfo>::new);
    let mut loading = use_signal(|| true);
    let mut error = use_signal(|| None::<String>);
    let mut refresh = use_signal(|| 0u64);
    let generation = use_memo(move || ui.read().generation);
    use_effect(move || {
        let selected_generation = generation();
        let _ = refresh();
        loading.set(true);
        error.set(None);
        providers.set(Vec::new());
        spawn(async move {
            let result = match network::client(ui) {
                Ok(api) => api.list_providers().await,
                Err(error) => Err(error),
            };
            if ui.read().generation != selected_generation {
                return;
            }
            match result {
                Ok(items) => providers.set(items),
                Err(_) => error.set(Some(
                    "Unable to load providers. Check the server connection and retry.".into(),
                )),
            }
            loading.set(false);
        });
    });
    rsx! {
        h3 { "Providers" }
        if loading() { p { role:"status", "Loading providers…" } }
        if let Some(message) = error() {
            div { class:"error", role:"alert", "{message}" }
            button { onclick:move |_| refresh += 1, "Retry" }
        }
        if !loading() && error().is_none() && providers.read().is_empty() {
            p { class:"muted", "No providers available." }
        }
        div { class:"profile-list",
            for provider in providers() {
                ProviderCard { key:"{provider.id.as_str()}", id:provider.id, authed:provider.authed, signed_in:provider.signed_in, supports_login:provider.supports_login, providers }
            }
        }
    }
}

/// Device-code sign-in, started when the card opens it: shows the code and
/// link, then waits for the server to report that the user approved it.
#[component]
fn ProviderSignIn(
    id: ProviderType,
    mut providers: Signal<Vec<ProviderInfo>>,
    on_close: EventHandler<()>,
    on_manual: EventHandler<()>,
) -> Element {
    let ui = use_context::<Signal<Ui>>();
    let mut login = use_signal(|| None::<psa::api::ProviderLogin>);
    let mut error = use_signal(|| None::<String>);
    let mut start = move || {
        let generation = ui.read().generation;
        let Ok(api) = network::client(ui) else {
            error.set(Some("Unable to connect to the server.".into()));
            return;
        };
        error.set(None);
        login.set(None);
        spawn(async move {
            let request = psa::api::StartProviderLogin { provider: id };
            let mut current = match api.start_provider_login(&request).await {
                Ok(current) => current,
                Err(_) => {
                    error.set(Some("Unable to start signing in. Please try again.".into()));
                    return;
                }
            };
            let login_id = current.id;
            loop {
                if ui.read().generation != generation {
                    return;
                }
                login.set(Some(current.clone()));
                match current.status {
                    psa::api::ProviderLoginStatus::Pending => {}
                    psa::api::ProviderLoginStatus::Complete => break,
                    psa::api::ProviderLoginStatus::Failed { message } => {
                        login.set(None);
                        error.set(Some(message));
                        return;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                current = match api.get_provider_login(login_id).await {
                    Ok(current) => current,
                    Err(_) => {
                        login.set(None);
                        error.set(Some("Lost track of the sign-in. Please try again.".into()));
                        return;
                    }
                };
            }

            if let Ok(items) = api.list_providers().await {
                providers.set(items);
            }
            spawn(network::refresh_metadata(ui));
            on_close.call(());
        });
    };
    use_hook(start);
    // Closing the panel drops this scope, which also stops the polling task.
    let mut cancel_login = move || {
        if let (Some(current), Ok(api)) = (login.take(), network::client(ui)) {
            dioxus::core::spawn_forever(async move {
                let _ = api.cancel_provider_login(current.id).await;
            });
        }
    };
    rsx! {
        div { class:"provider-sign-in", role:"status",
            if let Some(message) = error() {
                p { class:"error", role:"alert", "{message}" }
            } else if let Some(current) = login() {
                p { "Open " a { href:"{current.verification_url}", target:"_blank", "{current.verification_url}" } " and enter this code:" }
                p { strong { class:"provider-user-code", "{current.user_code}" } }
                p { class:"muted", "Waiting for approval…" }
            } else {
                p { class:"muted", "Starting sign-in…" }
            }
            div { class:"provider-actions",
                if error().is_some() {
                    button { class:"primary", r#type:"button", onclick:move |_| start(), "Try again" }
                }
                button { r#type:"button", onclick:move |_| { cancel_login(); on_manual.call(()); }, "Enter access token instead" }
                button { class:"profile-delete", r#type:"button", onclick:move |_| { cancel_login(); on_close.call(()); }, "Cancel sign-in" }
            }
        }
    }
}

#[component]
pub(crate) fn ProviderCard(
    id: ProviderType,
    authed: bool,
    signed_in: bool,
    supports_login: bool,
    mut providers: Signal<Vec<ProviderInfo>>,
) -> Element {
    let ui = use_context::<Signal<Ui>>();
    let mut editing = use_signal(|| false);
    let mut signing_in = use_signal(|| false);
    let mut credential = use_signal(String::new);
    let mut confirming = use_signal(|| false);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let name = id.name();
    let credential_name = match id {
        ProviderType::Openrouter => "API key",
        ProviderType::OpenAiCodex => "Access token",
    };
    let mut save = move |value: Option<String>| {
        let generation = ui.read().generation;
        let api = match network::client(ui) {
            Ok(api) => api,
            Err(_) => {
                error.set(Some("Unable to connect to the server.".into()));
                return;
            }
        };
        pending.set(true);
        error.set(None);
        spawn(async move {
            let result = api
                .set_provider_credential(&SetProviderCredential {
                    provider: id,
                    credential: value,
                })
                .await;
            if ui.read().generation != generation {
                return;
            }
            match result {
                Ok(updated) => {
                    if let Some(item) = providers.write().iter_mut().find(|p| p.id == id) {
                        *item = updated;
                    }
                    credential.set(String::new());
                    editing.set(false);
                    confirming.set(false);
                    spawn(network::refresh_metadata(ui));
                }
                Err(_) => error.set(Some(
                    "Unable to update provider credentials. Please try again.".into(),
                )),
            }
            pending.set(false);
        });
    };
    let mut remove = save.clone();
    rsx! {
        article { class:"profile-card provider-card",
            div { class:"profile-card-heading",
                div { strong { "{name}" } div { class:"muted", if signed_in { "Signed in" } else if authed { "Configured" } else { "Not configured" } } }
                if !editing() && !signing_in() {
                    button { disabled:pending(), "aria-label":format!("{} credentials for {}", if authed { "Edit" } else { "Add" }, name), onclick:move |_| {
                        confirming.set(false);
                        error.set(None);
                        if supports_login { signing_in.set(true) } else { editing.set(true) }
                    }, if authed { "Edit" } else { "Add" } }
                }
            }
            if let Some(message) = error() { p { class:"error", role:"alert", "{message}" } }
            if editing() {
                form { onsubmit:move |event: FormEvent| {
                    event.prevent_default(); event.stop_propagation();
                    if pending() { return; }
                    if let Some(value) = form_text(&event, "credential") {
                        if !value.trim().is_empty() { save(Some(value)); }
                    }
                },
                label { r#for:format!("provider-credential-{}", id.as_str()), "{credential_name}" }
                crate::input::BrowserInput { id:format!("provider-credential-{}", id.as_str()), name:"credential", aria_label:credential_name, r#type:"password", required:true, initial_value:credential(), disabled:pending(), onedit:move |snapshot: crate::input::InputSnapshot| { if *credential.peek() != snapshot.text { credential.set(snapshot.text); } } }
                p { class:"muted", "Enter a new credential" }
                div { class:"provider-actions",
                    button { class:"primary", r#type:"submit", disabled:pending(), "Save" }
                    button { r#type:"button", disabled:pending(), onclick:move |_| { credential.set(String::new()); editing.set(false); error.set(None); }, "Cancel" }
                }
                }
            }
            if signing_in() {
                ProviderSignIn { id, providers,
                    on_close:move |_| signing_in.set(false),
                    on_manual:move |_| { signing_in.set(false); editing.set(true); },
                }
            }
            if authed && !editing() && !signing_in() && !confirming() {
                button { class:"profile-delete", disabled:pending(), "aria-label":format!("Delete credentials for {}", name), onclick:move |_| { error.set(None); confirming.set(true); }, "Delete credentials" }
            }
            if confirming() {
                div { class:"local-server-confirm", role:"alert", p { "Delete credentials for {name}?" }
                    button { disabled:pending(), onclick:move |_|remove(None), "Confirm delete" }
                    button { disabled:pending(), onclick:move |_|confirming.set(false), "Cancel" }
                }
            }
        }
    }
}
