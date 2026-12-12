use super::*;
use psa_agents::{
    client_queries::ClientQueries,
    publication::Publication,
    supervisor::{SupervisorClient, SupervisorCommand},
};

const SESSION: SessionId = SessionId(1);

async fn fixture() -> (
    tempfile::TempDir,
    ClientQueries,
    actors::Mailbox<SupervisorCommand>,
    State,
) {
    let directory = tempfile::tempdir().unwrap();
    let database = psa_store::Database::open(directory.path().join("reprompt.sqlite3"))
        .await
        .unwrap();
    let publication = Publication::default();
    let queries = ClientQueries::start(publication.clone());
    let (sender, manager) = actors::channel(32);
    let runtime = RuntimeHandle::new(
        database,
        publication,
        SupervisorClient::new(sender),
        queries.handle(),
        std::sync::Arc::new(crate::bundles::BuiltinComponents::default()),
    );
    (directory, queries, manager, State::new(SESSION, runtime))
}

fn schedule(interval_secs: u64, while_parent_busy: bool) -> RepromptSchedule {
    RepromptSchedule {
        prompt: "check the queue".into(),
        interval_secs,
        jitter_secs: Some(0),
        while_parent_busy,
    }
}

fn update(state: &mut State, agent: u64, revision: u64, active: Option<ActiveSchedule>) {
    state.handle_command(Command::Update {
        agent: AgentId(agent),
        revision,
        schedule: active,
    });
}

fn active(interval_secs: u64, parent: Option<u64>) -> Option<ActiveSchedule> {
    Some(ActiveSchedule {
        schedule: schedule(interval_secs, parent.is_some()),
        parent: parent.map(AgentId),
    })
}

fn started(state: &mut State, agent: u64) {
    state.handle_command(Command::Lifecycle(AgentLifecycleEvent::Started {
        session_id: SESSION,
        agent_id: AgentId(agent),
        run_id: format!("run-{agent}"),
    }));
}

fn finished(state: &mut State, agent: u64) {
    state.handle_command(Command::Lifecycle(AgentLifecycleEvent::Finished {
        session_id: SESSION,
        agent_id: AgentId(agent),
        run_id: format!("run-{agent}"),
        outcome: psa_agents::lifecycle::AgentRunOutcome::Interrupted,
        final_text: None,
    }));
}

fn next_fire(state: &State, agent: u64) -> Option<Instant> {
    state.entries[&AgentId(agent)].next_fire
}

#[tokio::test]
async fn idle_agents_arm_now_and_running_agents_arm_when_their_run_finishes() {
    let (_directory, _queries, _manager, mut state) = fixture().await;
    tokio::time::pause();
    let start = Instant::now();
    update(&mut state, 1, 1, active(60, None));
    assert_eq!(next_fire(&state, 1), Some(start + Duration::from_secs(60)));

    started(&mut state, 2);
    update(&mut state, 2, 1, active(60, None));
    assert_eq!(next_fire(&state, 2), None);

    tokio::time::advance(Duration::from_secs(5)).await;
    // Interrupted runs re-arm as well; their ticks are skipped by the runtime.
    finished(&mut state, 2);
    assert_eq!(next_fire(&state, 2), Some(start + Duration::from_secs(65)));

    started(&mut state, 1);
    assert_eq!(next_fire(&state, 1), None);
}

#[tokio::test]
async fn due_ticks_submit_and_rearm_but_skip_running_agents() {
    let (_directory, _queries, _manager, mut state) = fixture().await;
    tokio::time::pause();
    update(&mut state, 1, 1, active(60, None));
    update(&mut state, 2, 1, active(60, None));
    state.running.insert(AgentId(2));
    state.entries.get_mut(&AgentId(2)).unwrap().next_fire = Some(Instant::now());

    tokio::time::advance(Duration::from_secs(60)).await;
    state.fire_due();
    assert_eq!(state.submissions.len(), 1);
    assert_eq!(
        next_fire(&state, 1),
        Some(Instant::now() + Duration::from_secs(60))
    );
    assert_eq!(next_fire(&state, 2), None);
}

#[tokio::test]
async fn parent_dependent_schedules_wait_for_the_parent_to_run() {
    let (_directory, _queries, _manager, mut state) = fixture().await;
    tokio::time::pause();
    update(&mut state, 2, 1, active(30, Some(1)));

    tokio::time::advance(Duration::from_secs(30)).await;
    state.fire_due();
    assert!(state.submissions.is_empty());
    assert_eq!(next_fire(&state, 2), None);

    started(&mut state, 1);
    let armed = Instant::now() + Duration::from_secs(30);
    assert_eq!(next_fire(&state, 2), Some(armed));

    tokio::time::advance(Duration::from_secs(30)).await;
    state.fire_due();
    assert_eq!(state.submissions.len(), 1);
}

#[tokio::test]
async fn older_revisions_never_replace_newer_updates() {
    let (_directory, _queries, _manager, mut state) = fixture().await;
    tokio::time::pause();
    update(&mut state, 1, 5, None);
    update(&mut state, 1, 3, active(60, None));
    assert!(state.entries.is_empty());

    update(&mut state, 1, 7, active(60, None));
    assert!(state.entries.contains_key(&AgentId(1)));
    update(&mut state, 1, 8, None);
    assert!(state.entries.is_empty());
}

#[tokio::test]
async fn submissions_ask_the_runtime_for_an_idle_only_harness_message() {
    let (_directory, _queries, mut manager, state) = fixture().await;
    let submission = tokio::spawn(submit_reprompt(
        state.runtime.clone(),
        SESSION,
        AgentId(4),
        "check the queue".into(),
    ));
    let Some(SupervisorCommand::SubmitIfIdle {
        session,
        agent,
        content,
        description,
        reply,
    }) = manager.recv().await
    else {
        panic!("expected an idle-only submission");
    };
    assert_eq!((session, agent), (SESSION, AgentId(4)));
    assert_eq!(
        serde_json::to_value(content).unwrap(),
        serde_json::to_value(crate::prompts::text("check the queue")).unwrap()
    );
    assert_eq!(description, REPROMPT_DESCRIPTION);
    let _ = reply.send(Ok(None));
    submission.await.unwrap();
}

#[test]
fn waits_add_jitter_within_its_bound() {
    let schedule = RepromptSchedule {
        jitter_secs: Some(10),
        ..schedule(60, false)
    };
    let now = Instant::now();
    for _ in 0..200 {
        let wait = next_wait(&schedule) - now;
        assert!(wait >= Duration::from_secs(60), "{wait:?}");
        assert!(wait <= Duration::from_secs(71), "{wait:?}");
    }
}
