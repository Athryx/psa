use psa::api::{Client, SecretSource, SetSecret};
use psa_models::ProviderRegistry;
use psa_store::Database;
use tokio::{net::TcpListener, sync::oneshot};

#[tokio::test]
async fn secrets_are_listed_and_saved_without_returning_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.toml");
    tokio::fs::write(&path, "[psa]\nclient_key = 'client'\nprobe_key = 'probe'\n")
        .await
        .unwrap();
    let providers = ProviderRegistry::load(&path)
        .await
        .unwrap()
        .with_auth_path(path.clone());
    // Ignore any TAVILY_API_KEY in the test environment.
    let secrets = providers.secrets().with_environment(|_| None);
    let providers = providers.with_secrets(secrets.clone());
    let database = Database::open(dir.path().join("db.sqlite")).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::new(&base, "client").unwrap();
    let (stop, stopped) = oneshot::channel();
    let server = tokio::spawn(psa_server::server::serve_with_providers(
        listener,
        database,
        providers,
        "client".into(),
        async {
            let _ = stopped.await;
        },
    ));

    let listed = client.list_secrets().await.unwrap();
    let tavily = listed
        .iter()
        .find(|secret| secret.name == "tavily_api_key")
        .unwrap();
    assert_eq!(tavily.source, None);
    assert_eq!(tavily.env_var.as_deref(), Some("TAVILY_API_KEY"));

    let http = reqwest::Client::new();
    let response = http
        .put(format!("{base}/secrets"))
        .bearer_auth("client")
        .json(&serde_json::json!({"name": "tavily_api_key", "value": "SECRET_SENTINEL"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(!response.text().await.unwrap().contains("SECRET_SENTINEL"));
    let saved = tokio::fs::read_to_string(&path).await.unwrap();
    assert!(saved.contains("[secrets]\ntavily_api_key = \"SECRET_SENTINEL\""));
    let listed = client.list_secrets().await.unwrap();
    assert!(!format!("{listed:?}").contains("SECRET_SENTINEL"));
    assert_eq!(listed[0].source, Some(SecretSource::File));

    for body in [
        serde_json::json!({"name": "unknown", "value": "SECRET_SENTINEL"}),
        serde_json::json!({"name": "tavily_api_key"}),
        serde_json::json!({"name": "tavily_api_key", "value": "  "}),
        serde_json::json!({"name": "tavily_api_key", "value": 5}),
    ] {
        let response = http
            .put(format!("{base}/secrets"))
            .bearer_auth("client")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400, "{body}");
        assert!(!response.text().await.unwrap().contains("SECRET_SENTINEL"));
    }
    // Rejected requests leave the saved secret in place.
    assert!(
        tokio::fs::read_to_string(&path)
            .await
            .unwrap()
            .contains("SECRET_SENTINEL")
    );

    let removed = client
        .set_secret(&SetSecret {
            name: "tavily_api_key".into(),
            value: None,
        })
        .await
        .unwrap();
    assert_eq!(removed.source, None);
    assert!(
        !tokio::fs::read_to_string(&path)
            .await
            .unwrap()
            .contains("secrets")
    );

    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}
