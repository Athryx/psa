//! The board read cursor is staged by nested CodeMode function calls and saved
//! with the enclosing tool call's result.

use super::new_board_messages::NewBoardMessages;
use super::*;
use crate::{prompts, tools::Tool};
use llm_api::api::ToolDefinition;
use psa_agents::{
    NewAgent,
    agent_context::AgentContext,
    agent_manager::testing::{Fixture, append_tool_call, finish, load_tool_result},
    cancellation::Cancellation,
    tools::{DynTool, ToolOutput, typed_tool_execute},
};
use psa_store::{NewBoardPost, PrivateEvent, PrivateEventKind};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReaderArgs {
    /// The `limit` of each nested `new_board_messages` call, in order.
    limits: Vec<u32>,
}

/// Stands in for CodeMode: calls the function through nested invocations and
/// reports the post IDs each call returned.
struct BoardReader;

impl BoardReader {
    async fn execute_typed(
        &self,
        arguments: ReaderArgs,
        context: &mut AgentContext<'_>,
        _cancellation: Cancellation,
    ) -> ToolOutput {
        let mut batches = Vec::new();
        for limit in arguments.limits {
            let mut child = context.child_invocation().unwrap();
            let (_sender, cancellation) = Cancellation::channel();
            let posts = NewBoardMessages
                .execute(json!({"limit": limit}), &mut child, cancellation)
                .await
                .unwrap();
            let ids: Vec<_> = posts
                .as_array()
                .unwrap()
                .iter()
                .map(|post| post["id"].clone())
                .collect();
            batches.push(Value::Array(ids));
        }
        ToolOutput::success(prompts::text(Value::Array(batches).to_string()))
    }
}

impl Tool for BoardReader {
    fn id(&self) -> psa::api::ToolId {
        psa::api::ToolId::CodeMode
    }

    fn tool_definition(&self) -> ToolDefinition {
        ToolDefinition::for_type::<ReaderArgs>("board_reader", "Reads the board.", Some(false))
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_tool_execute!(ReaderArgs, execute_typed);
}

async fn post(fixture: &Fixture, session: psa::api::SessionId, sender: psa::api::AgentId) {
    let mut cursor = fixture.database.write().await.unwrap();
    cursor
        .add_board_post(NewBoardPost {
            session_id: session,
            sender,
            everyone: true,
            mentions: vec![],
            content: "hello".into(),
        })
        .await
        .unwrap();
    cursor.commit().await.unwrap();
}

async fn saved_cursor(fixture: &Fixture, agent: psa::api::AgentId) -> Option<PrivateEvent> {
    let mut cursor = fixture.database.read().await.unwrap();
    let event = cursor
        .load_latest_private_event(agent, None, PrivateEventKind::BoardCursor)
        .await
        .unwrap();
    cursor.close().await.unwrap();
    event
}

#[tokio::test]
async fn cursor_advances_within_a_call_and_is_saved_with_its_result() {
    let fixture = Fixture::new().await;
    let mut state = fixture
        .state(vec![Box::new(BoardReader) as Box<dyn DynTool>], &[])
        .await;
    let (session, reader) = (state.session().id, state.agent().id);
    let mut cursor = fixture.database.write().await.unwrap();
    let other = cursor
        .create_agent(
            session,
            NewAgent {
                subagent_parent_id: None,
                interactive: false,
                hidden: false,
                definition_id: psa::api::AgentDefinitionId(1),
                name: "other".into(),
            },
        )
        .await
        .unwrap()
        .id;
    cursor.commit().await.unwrap();
    post(&fixture, session, other).await;
    post(&fixture, session, other).await;
    post(&fixture, session, reader).await;

    // Later calls in one invocation see the cursor staged by earlier ones; the
    // reader's own post is skipped but still marked read.
    append_tool_call(
        &mut state,
        "first",
        "board_reader",
        json!({"limits": [1, 1, 5]}),
    )
    .await;
    let (controls, run) = fixture.run(state).await;
    let mut state = finish(run).await;
    drop(controls);
    let (error, text) = load_tool_result(&fixture, &state, "first").await;
    assert!(!error, "{text}");
    assert_eq!(text, "[[1],[2],[]]");
    assert!(matches!(
        saved_cursor(&fixture, reader).await,
        Some(PrivateEvent::BoardCursor(3))
    ));

    // A new invocation starts from the saved cursor.
    post(&fixture, session, other).await;
    append_tool_call(
        &mut state,
        "second",
        "board_reader",
        json!({"limits": [5, 5]}),
    )
    .await;
    let (controls, run) = fixture.run(state).await;
    let state = finish(run).await;
    drop(controls);
    let (error, text) = load_tool_result(&fixture, &state, "second").await;
    assert!(!error, "{text}");
    assert_eq!(text, "[[4],[]]");
    assert!(matches!(
        saved_cursor(&fixture, reader).await,
        Some(PrivateEvent::BoardCursor(4))
    ));
    fixture.close().await;
}
