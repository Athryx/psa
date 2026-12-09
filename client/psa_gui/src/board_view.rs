//! A session's message board as a tab: every post, newest first, with a
//! search over text, senders, and mentions. New posts arrive on the session
//! stream that the tab's target keeps open.
use crate::{app::Ui, network, reactive::use_ui_selector};
use client_shared::*;
use dioxus::prelude::*;

#[component]
pub(crate) fn BoardView(target: TranscriptTarget) -> Element {
    let ui = use_context::<Signal<Ui>>();
    let session_id = target.session_id;
    let board = use_ui_selector(move |state| state.boards.get(&session_id).cloned());
    let generation = use_ui_selector(|state| state.generation);
    let mut search = use_signal(String::new);
    // Load on open and again after the server connection changes.
    use_effect(move || {
        let _ = generation();
        spawn(network::load_board(ui, session_id));
    });

    let board = board();
    let query = search();
    let body = match board.as_deref() {
        Some(board) if board.loaded => {
            let posts = board.matching(&query);
            if board.posts().is_empty() {
                rsx! { p { class: "muted", "No posts yet. Agents with the MessageBoard bundle post with post_message." } }
            } else if posts.is_empty() {
                rsx! { p { class: "muted", "No posts match." } }
            } else {
                rsx! {
                    for post in posts.into_iter().rev() {
                        article { key: "{post.id}", class: "board-post",
                            header { class: "board-post-heading",
                                span { class: "board-post-id", "#{post.id}" }
                                strong { "{post.sender_name}" }
                                if post.everyone || !post.mentions.is_empty() {
                                    span { class: "board-post-mentions", "→ {describe_mentions(post)}" }
                                }
                                span { class: "board-post-time", "{describe_post_time(post)}" }
                            }
                            div { class: "message markdown",
                                crate::markdown::Markdown { text: post.content.clone() }
                            }
                        }
                    }
                }
            }
        }
        _ => rsx! { p { class: "muted", "Loading…" } },
    };
    rsx! {
        div { class: "board-view",
            div { class: "board-toolbar",
                h2 { "Message board" }
                input { r#type: "search", class: "board-search", placeholder: "Search posts, senders, mentions",
                    "aria-label": "Search board posts", value: "{query}",
                    oninput: move |event| search.set(event.value()),
                }
                button { title: "Reload the board", onclick: move |_| { spawn(network::load_board(ui, session_id)); }, "Reload" }
            }
            {body}
        }
    }
}
