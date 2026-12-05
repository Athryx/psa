use super::*;
use llm_api::providers::ProviderType;
use psa_agents::{publication::Publication, supervisor::Runtime};
use psa_models::SecretSpec;
use psa_store::Database;
use std::{num::NonZeroUsize, path::Path};

const SECRET: SecretSpec = SecretSpec {
    name: "test_key",
    label: "Test key",
    description: "",
    env_var: None,
    help_url: None,
    used_by: &[],
};

fn server_config(agent: &str, listen: &str, decisions: usize) -> String {
    format!(
        "default_agent_name = \"{agent}\"\n\n[server]\nlisten = \"{listen}\"\n\n[database]\npath = \"psa.sqlite3\"\n\n[sandboxes]\ndefault_image = \"image:1\"\n\n[decisions]\nmax_concurrent_calls = {decisions}\n"
    )
}

async fn reloader(dir: &Path) -> (ConfigReloader, Runtime) {
    let config_path = dir.join("config.toml");
    let auth_path = dir.join("auth.toml");
    tokio::fs::write(&config_path, server_config("root", "127.0.0.1:7000", 2))
        .await
        .unwrap();
    tokio::fs::write(&auth_path, "").await.unwrap();
    let config = load_server_config(&config_path).await.unwrap();

    let providers = ProviderRegistry::load(&auth_path)
        .await
        .unwrap()
        .with_auth_path(auth_path)
        .with_max_concurrent_decisions(config.decisions.max_concurrent_calls);
    let database = Database::open(dir.join("psa.sqlite3")).await.unwrap();
    let runtime = Runtime::start(
        database,
        Publication::default(),
        providers.clone(),
        crate::probes::ProbeRegistry::start("test".into()),
        Arc::new(psa_components::bundles::BuiltinComponents::default()),
    )
    .await
    .unwrap();
    let reloader = ConfigReloader {
        files: ConfigFiles {
            config_path,
            restart_settings: RestartSettings::new(&config),
        },
        providers,
        configuration: ConfigRegistry::new(dir.into()),
        runtime: runtime.handle.clone(),
        client_config: api::ClientConfig {
            default_agent_name: "root".into(),
            default_sandbox_image: None,
        }
        .into(),
    };
    (reloader, runtime)
}

#[tokio::test]
async fn reload_applies_both_files_and_reports_restart_only_settings() {
    let dir = tempfile::tempdir().unwrap();
    let (reloader, _runtime) = reloader(dir.path()).await;
    tokio::fs::write(
        dir.path().join("config.toml"),
        server_config("worker", "127.0.0.1:7001", 5),
    )
    .await
    .unwrap();
    tokio::fs::write(
        dir.path().join("auth.toml"),
        "[openrouter]\napi_key = \"sk-test\"\n\n[secrets]\ntest_key = \"value\"\n",
    )
    .await
    .unwrap();

    let reloaded = reloader.reload().await.unwrap();

    assert_eq!(reloaded.restart_required, vec!["server.listen".to_owned()]);
    let client_config = reloader.client_config.get();
    assert_eq!(client_config.default_agent_name, "worker");
    assert_eq!(
        client_config.default_sandbox_image.as_deref(),
        Some("image:1")
    );
    assert_eq!(
        reloader.providers.max_concurrent_decisions(),
        NonZeroUsize::new(5).unwrap()
    );
    assert!(reloader.providers.info(ProviderType::Openrouter).authed);
    let (secret, _) = reloader.providers.secrets().get(&SECRET).unwrap();
    assert_eq!(secret.expose(), "value");
}

#[tokio::test]
async fn invalid_files_leave_running_settings_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (reloader, _runtime) = reloader(dir.path()).await;
    tokio::fs::write(
        dir.path().join("config.toml"),
        server_config("worker", "127.0.0.1:7000", 5),
    )
    .await
    .unwrap();
    tokio::fs::write(dir.path().join("auth.toml"), "[openrouter\n")
        .await
        .unwrap();

    assert!(matches!(
        reloader.reload().await,
        Err(ReloadError::Auth(AuthError::Invalid))
    ));
    assert_eq!(reloader.client_config.get().default_agent_name, "root");
    assert_eq!(
        reloader.providers.max_concurrent_decisions(),
        NonZeroUsize::new(2).unwrap()
    );

    tokio::fs::write(dir.path().join("config.toml"), "not toml")
        .await
        .unwrap();
    assert!(matches!(
        reloader.reload().await,
        Err(ReloadError::Config(_))
    ));
}
