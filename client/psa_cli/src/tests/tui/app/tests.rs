use super::*;
use psa::api::{AgentId, PendingDelta, PendingDeltaOp, SessionId};

fn new_app() -> App {
    // Requests fail to connect; the test only looks at local state.
    let connection = client_shared::ConnectionSettings {
        api_url: "http://127.0.0.1:9".into(),
        client_key: "key".into(),
    };
    let client = psa::api::Client::new(&connection.api_url, &connection.client_key).unwrap();
    let (events, _) = tokio::sync::mpsc::unbounded_channel();
    App::new(
        crate::tui::network::Network::new(client, events),
        &connection,
        None,
        crate::tui::settings::TuiSettings::default(),
        std::env::temp_dir().join("psa-tui-test-settings.toml"),
    )
}

#[tokio::test]
async fn a_missed_streamed_update_reconnects_the_agent_view() {
    let mut app = new_app();
    app.open_agent(SessionId(1), AgentId(2));
    let generation = app.view.as_ref().unwrap().generation;

    // A delta for an item this transcript never saw leaves a gap.
    app.apply(AppEvent::Stream {
        generation,
        message: StreamMessage::Delta {
            delta: PendingDelta {
                id: "turn:0".into(),
                session_id: SessionId(1),
                agent_id: AgentId(2),
                base_revision: 1,
                revision: 2,
                ops: vec![PendingDeltaOp::AppendText {
                    path: Vec::new(),
                    text: "more".into(),
                }],
            },
        },
    });

    let view = app.view.as_ref().unwrap();
    assert_eq!(view.generation, generation + 1);
    assert_eq!(view.connection, "reconnecting");
}
