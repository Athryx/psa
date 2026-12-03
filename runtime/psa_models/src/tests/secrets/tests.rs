use super::*;
use crate::ProviderRegistry;
use std::collections::HashMap;

const SPEC: SecretSpec = SecretSpec {
    name: "example_api_key",
    label: "Example API key",
    description: "For tests.",
    env_var: Some("EXAMPLE_API_KEY"),
    help_url: None,
    used_by: &[BundleId::WebSearch],
};

fn environment(values: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + Send + Sync {
    let values: HashMap<String, String> = values
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    move |name| values.get(name).cloned()
}

fn value(store: &SecretStore) -> Option<(String, SecretSource)> {
    store
        .get(&SPEC)
        .map(|(secret, source)| (secret.expose().to_owned(), source))
}

#[tokio::test]
async fn saves_and_removes_secrets_preserving_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("auth.toml");
    let original =
        "# keep\n[psa]\nprobe_key = 'p'\nclient_key = 'c'\n\n[openrouter]\napi_key = 'or'\n";
    tokio::fs::write(&path, original).await.unwrap();

    let registry = ProviderRegistry::load(&path)
        .await
        .unwrap()
        .with_auth_path(path.clone());
    let store = registry.secrets().with_environment(environment(&[]));
    assert_eq!(store.info(&SPEC).source, None);

    let info = store.set(&SPEC, Some("  saved \n")).await.unwrap();
    assert_eq!(info.source, Some(SecretSource::File));
    assert_eq!(value(&store), Some(("saved".into(), SecretSource::File)));
    // Clones share saved values, and a reload sees them.
    assert!(registry.secrets().get(&SPEC).is_some());
    let reloaded = ProviderRegistry::load(&path).await.unwrap().secrets();
    assert_eq!(reloaded.get(&SPEC).unwrap().0.expose(), "saved");
    // Provider credentials still load from the updated file.
    assert!(
        ProviderRegistry::load(&path)
            .await
            .unwrap()
            .provider(llm_api::providers::ProviderType::Openrouter)
            .is_some()
    );

    store.set(&SPEC, None).await.unwrap();
    assert_eq!(value(&store), None);
    assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), original);
}

#[tokio::test]
async fn environment_overrides_the_saved_value() {
    let store = SecretStore::new([("example_api_key".to_string(), "saved".to_string())].into())
        .with_environment(environment(&[("EXAMPLE_API_KEY", " from-env ")]));
    assert_eq!(
        value(&store),
        Some(("from-env".into(), SecretSource::Environment))
    );

    let blank = SecretStore::new([("example_api_key".to_string(), "saved".to_string())].into())
        .with_environment(environment(&[("EXAMPLE_API_KEY", "  ")]));
    assert_eq!(value(&blank), Some(("saved".into(), SecretSource::File)));
}

#[tokio::test]
async fn rejects_invalid_values_and_malformed_files_without_writing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("auth.toml");
    let store = SecretStore::default()
        .with_environment(environment(&[]))
        .with_auth_path(path.clone());

    for invalid in ["", "   ", "a\nb"] {
        assert!(matches!(
            store.set(&SPEC, Some(invalid)).await,
            Err(AuthError::InvalidCredential)
        ));
    }
    assert!(!path.exists());

    let malformed = "[secrets]\nexample_api_key = 1 # SECRET_SENTINEL\n";
    tokio::fs::write(&path, malformed).await.unwrap();
    let error = store.set(&SPEC, Some("new")).await.unwrap_err();
    assert!(matches!(error, AuthError::Invalid));
    assert!(!error.to_string().contains("SECRET_SENTINEL"));
    assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), malformed);
}

#[tokio::test]
async fn setting_without_an_auth_file_is_unavailable() {
    let store = SecretStore::default();
    assert!(matches!(
        store.set(&SPEC, Some("value")).await,
        Err(AuthError::Unavailable)
    ));
}
