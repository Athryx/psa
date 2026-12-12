use super::*;
use wire::{BundleConfig, RepromptCommand, RepromptSchedule};

async fn send_reprompt(
    harness: &Harness,
    agent: &wire::Agent,
    command: RepromptCommand,
) -> wire::CommandResult {
    harness
        .client
        .send_command(
            agent.session_id,
            agent.id,
            wire::CommandDelivery::Queue,
            wire::AgentCommand::Reprompt(command),
        )
        .await
        .unwrap()
}

/// The schedule survives a restart: the restarted runtime restores it and
/// reprompts the idle agent with a harness message, without any request.
#[tokio::test]
async fn reprompt_schedules_resume_after_a_restart_and_wake_the_idle_agent() {
    let mut harness = Harness::start_with_probe(Vec::new(), false).await;
    let mut config = agent_config("default");
    config.bundles = vec![
        startup(),
        BundleConfig::StopWithoutTools,
        BundleConfig::Reprompt,
    ];
    harness.upsert_config(config).await;
    let (session, agent) = harness.create_agent().await;
    harness.wait_stopped(session.id).await;

    let parent_only = send_reprompt(
        &harness,
        &agent,
        RepromptCommand::parse("10s --while-parent-busy check the queue").unwrap(),
    )
    .await;
    assert_eq!(parent_only.outcome, wire::CommandOutcome::Failed);

    let schedule = RepromptSchedule {
        prompt: "check the queue".into(),
        interval_secs: wire::MIN_REPROMPT_INTERVAL_SECS,
        jitter_secs: Some(0),
        while_parent_busy: false,
    };
    let set = send_reprompt(&harness, &agent, RepromptCommand::Set(schedule)).await;
    assert_eq!(set.outcome, wire::CommandOutcome::Succeeded, "{set:?}");
    assert!(set.output.unwrap().starts_with("Reprompt active"));

    harness.stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), harness.server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(harness.requests.try_recv().is_err());

    // Restart a server over the same database, as after a crash or upgrade.
    let db = Database::open(harness._dir.path().join("test.sqlite3"))
        .await
        .unwrap();
    let provider = OpenAiCompletions::new(
        format!("http://{}/inference", harness.fake_address),
        "fake-key",
        ProviderType::Openrouter,
        OpenAiCompletionsConfig::default(),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let probes = ProbeRegistry::start(fake_probe::PROBE_KEY.into());
    let server = tokio::spawn(psa_server::server::serve_with_configuration(
        listener,
        db.clone(),
        ProviderRegistry::new(vec![Provider::Completions(provider)]),
        probes.clone(),
        psa_server::config_registry::ConfigRegistry::new(harness._dir.path().join("config")),
        psa_server::config::default_model_config(),
        "test-client-key".into(),
        async {
            let _ = stopped.await;
        },
    ));
    let _probe = fake_probe::connect_with_files(address, &probes, Default::default()).await;

    let request = tokio::time::timeout(Duration::from_secs(30), harness.requests.recv())
        .await
        .expect("restored schedule reprompts the agent")
        .unwrap();
    assert!(request.to_string().contains("check the queue"), "{request}");

    let events = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut cursor = db.read().await.unwrap();
            let agent = cursor.get_agent(agent.id).await.unwrap();
            let events = cursor.load_all_events(agent.id).await.unwrap();
            cursor.close().await.unwrap();
            if agent.state == AgentState::Idle
                && events
                    .iter()
                    .any(|event| matches!(&event.kind, EventType::InferenceResultEnd(_)))
            {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let reprompt = events
        .iter()
        .find_map(|event| match &event.kind {
            EventType::Message(message) if message.message_type == MessageType::Harness => {
                Some(message)
            }
            _ => None,
        })
        .expect("reprompt is a harness message");
    assert_eq!(reprompt.description.as_deref(), Some("Reprompt"));

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    harness.fake_stop.send_replace(true);
}
