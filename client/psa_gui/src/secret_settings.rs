//! The Secrets settings tab: API keys that the server's bundles use. Values
//! are sent to the server once and never shown or returned.

use crate::{app::Ui, network};
use dioxus::prelude::*;
use psa::api::{SecretInfo, SecretSource, SetSecret};

#[component]
pub(crate) fn SecretSettings() -> Element {
    let ui = use_context::<Signal<Ui>>();
    let mut secrets = use_signal(Vec::<SecretInfo>::new);
    let mut loading = use_signal(|| true);
    let mut error = use_signal(|| None::<String>);
    let mut refresh = use_signal(|| 0u64);
    let generation = use_memo(move || ui.read().generation);
    use_effect(move || {
        let selected_generation = generation();
        let _ = refresh();
        loading.set(true);
        error.set(None);
        secrets.set(Vec::new());
        spawn(async move {
            let result = match network::client(ui) {
                Ok(api) => api.list_secrets().await,
                Err(error) => Err(error),
            };
            if ui.read().generation != selected_generation {
                return;
            }
            match result {
                Ok(items) => secrets.set(items),
                Err(_) => error.set(Some(
                    "Unable to load secrets. Check the server connection and retry.".into(),
                )),
            }
            loading.set(false);
        });
    });
    rsx! {
        h3 { "Secrets" }
        p { class:"muted", "API keys used by agent bundles. They are saved in the server's auth.toml and never shown again." }
        if loading() { p { role:"status", "Loading secrets…" } }
        if let Some(message) = error() {
            div { class:"error", role:"alert", "{message}" }
            button { onclick:move |_| refresh += 1, "Retry" }
        }
        if !loading() && error().is_none() && secrets.read().is_empty() {
            p { class:"muted", "No bundles on this server use secrets." }
        }
        div { class:"profile-list",
            for secret in secrets() {
                SecretCard { key:"{secret.name}", info:secret, secrets }
            }
        }
    }
}

fn status_text(info: &SecretInfo) -> String {
    match (info.source, &info.env_var) {
        (Some(SecretSource::Environment), Some(env_var)) => {
            format!("Set by {env_var} on the server")
        }
        (Some(SecretSource::Environment), None) => "Set by the server environment".into(),
        (Some(SecretSource::File), _) => "Configured".into(),
        (None, _) => "Not configured".into(),
    }
}

#[component]
pub(crate) fn SecretCard(info: SecretInfo, mut secrets: Signal<Vec<SecretInfo>>) -> Element {
    let ui = use_context::<Signal<Ui>>();
    let mut editing = use_signal(|| false);
    let mut value = use_signal(String::new);
    let mut confirming = use_signal(|| false);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let name = info.name.clone();
    let label = info.label.clone();
    let saved = info.source == Some(SecretSource::File);
    let from_environment = info.source == Some(SecretSource::Environment);
    let used_by = info
        .used_by
        .iter()
        .map(|bundle| format!("{bundle:?}"))
        .collect::<Vec<_>>()
        .join(", ");

    let mut save = {
        let name = name.clone();
        move |new_value: Option<String>| {
            let generation = ui.read().generation;
            let Ok(api) = network::client(ui) else {
                error.set(Some("Unable to connect to the server.".into()));
                return;
            };
            pending.set(true);
            error.set(None);
            let name = name.clone();
            spawn(async move {
                let request = SetSecret {
                    name: name.clone(),
                    value: new_value,
                };
                let result = api.set_secret(&request).await;
                if ui.read().generation != generation {
                    return;
                }
                match result {
                    Ok(updated) => {
                        if let Some(item) = secrets.write().iter_mut().find(|s| s.name == name) {
                            *item = updated;
                        }
                        value.set(String::new());
                        editing.set(false);
                        confirming.set(false);
                    }
                    Err(_) => error.set(Some(
                        "Unable to update the secret. Please try again.".into(),
                    )),
                }
                pending.set(false);
            });
        }
    };
    let mut remove = save.clone();
    let input_id = format!("secret-{name}");
    rsx! {
        article { class:"profile-card provider-card",
            div { class:"profile-card-heading",
                div { strong { "{label}" } div { class:"muted", "{status_text(&info)}" } }
                if !editing() {
                    button { disabled:pending(), "aria-label":format!("{} {}", if saved { "Replace" } else { "Add" }, label), onclick:move |_| {
                        confirming.set(false);
                        error.set(None);
                        editing.set(true);
                    }, if saved { "Replace" } else { "Add" } }
                }
            }
            p { class:"muted", "{info.description}" }
            if !used_by.is_empty() { p { class:"muted", "Used by: {used_by}" } }
            if from_environment { p { class:"muted", "The environment variable overrides any value saved here." } }
            if let Some(url) = &info.help_url { p { class:"muted", "Get one at " a { href:"{url}", target:"_blank", "{url}" } } }
            if let Some(message) = error() { p { class:"error", role:"alert", "{message}" } }
            if editing() {
                form { onsubmit:move |event: FormEvent| {
                    event.prevent_default(); event.stop_propagation();
                    if pending() { return; }
                    if let Some(text) = crate::views::form_text(&event, "secret") && !text.trim().is_empty() {
                        save(Some(text));
                    }
                },
                label { r#for:"{input_id}", "{label}" }
                crate::input::BrowserInput { id:input_id.clone(), name:"secret", aria_label:label.clone(), r#type:"password", required:true, initial_value:value(), disabled:pending(), onedit:move |snapshot: crate::input::InputSnapshot| { if *value.peek() != snapshot.text { value.set(snapshot.text); } } }
                p { class:"muted", "Enter a new value" }
                div { class:"provider-actions",
                    button { class:"primary", r#type:"submit", disabled:pending(), "Save" }
                    button { r#type:"button", disabled:pending(), onclick:move |_| { value.set(String::new()); editing.set(false); error.set(None); }, "Cancel" }
                }
                }
            }
            if saved && !editing() && !confirming() {
                button { class:"profile-delete", disabled:pending(), "aria-label":format!("Delete {}", label), onclick:move |_| { error.set(None); confirming.set(true); }, "Delete" }
            }
            if confirming() {
                div { class:"local-server-confirm", role:"alert", p { "Delete the saved {label}?" }
                    button { disabled:pending(), onclick:move |_| remove(None), "Confirm delete" }
                    button { disabled:pending(), onclick:move |_| confirming.set(false), "Cancel" }
                }
            }
        }
    }
}
