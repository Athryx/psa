use super::*;
use axum::{Json, Router, extract::State, http::HeaderMap, http::StatusCode, routing::post};
use serde_json::{Value, json};
use std::sync::Mutex;

/// A request the fake API received: path, authorization header, and body.
#[derive(Clone)]
struct Request {
    path: String,
    authorization: Option<String>,
    body: Value,
}

#[derive(Clone, Default)]
struct Recorded(Arc<Mutex<Vec<Request>>>);

/// A fake Tavily API answering every request with `status` and `body`.
async fn fake_tavily(status: StatusCode, body: String) -> (String, Recorded) {
    let recorded = Recorded::default();
    let handler = |path: &'static str| {
        let body = body.clone();
        move |State(recorded): State<Recorded>, headers: HeaderMap, Json(request): Json<Value>| {
            let body = body.clone();
            async move {
                let authorization = headers
                    .get("authorization")
                    .map(|value| value.to_str().unwrap().to_owned());
                recorded.0.lock().unwrap().push(Request {
                    path: path.into(),
                    authorization,
                    body: request,
                });
                (status, body)
            }
        }
    };
    let app = Router::new()
        .route("/search", post(handler("search")))
        .route("/extract", post(handler("extract")))
        .with_state(recorded.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/"), recorded)
}

fn secrets(key: Option<&str>) -> SecretStore {
    let saved = key
        .map(|key| [(TAVILY_API_KEY.name.to_owned(), key.to_owned())].into())
        .unwrap_or_default();
    SecretStore::new(saved).with_environment(|_| None)
}

#[tokio::test]
async fn search_sends_the_key_and_body_and_parses_results() {
    let body = json!({
        "answer": "An answer.",
        "results": [{"title": "Rust", "url": "https://rust-lang.org", "content": "A language."}],
        "failed_results": [{"url": "https://down.example", "error": "timeout"}]
    });
    let (endpoint, recorded) = fake_tavily(StatusCode::OK, body.to_string()).await;
    let tavily = Tavily::with_endpoint(secrets(Some("tvly-test")), &endpoint);

    let response = tavily
        .search(&json!({"query": "rust", "max_results": 5}))
        .await
        .unwrap();
    let recorded = recorded.0.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].path, "search");
    assert_eq!(
        recorded[0].authorization.as_deref(),
        Some("Bearer tvly-test")
    );
    assert_eq!(recorded[0].body, json!({"query": "rust", "max_results": 5}));

    let text = format_response(&response, false, 2_000, 40_000);
    assert!(text.starts_with(UNTRUSTED_NOTICE));
    assert!(text.contains("Answer: An answer."));
    assert!(text.contains("[1] Rust\nhttps://rust-lang.org\nA language."));
    assert!(text.contains("Failed: https://down.example (timeout)"));
}

#[tokio::test]
async fn a_key_saved_later_applies_to_existing_clients() {
    let (endpoint, recorded) = fake_tavily(StatusCode::OK, "{}".into()).await;
    let store = secrets(None);
    let tavily = Tavily::with_endpoint(store.clone(), &endpoint);

    let error = tavily.search(&json!({"query": "q"})).await.unwrap_err();
    assert!(matches!(error, TavilyError::MissingKey));
    assert!(error.to_string().contains("Settings → Secrets"));
    assert!(recorded.0.lock().unwrap().is_empty());

    let directory = tempfile::tempdir().unwrap();
    let store = store.with_auth_path(directory.path().join("auth.toml"));
    store.set(&TAVILY_API_KEY, Some("tvly-new")).await.unwrap();
    tavily.search(&json!({"query": "q"})).await.unwrap();
    assert_eq!(
        recorded.0.lock().unwrap()[0].authorization.as_deref(),
        Some("Bearer tvly-new")
    );
}

#[tokio::test]
async fn reports_rejected_keys_and_bounded_errors_without_the_key() {
    let (endpoint, _) = fake_tavily(StatusCode::UNAUTHORIZED, "{}".into()).await;
    let tavily = Tavily::with_endpoint(secrets(Some("tvly-SECRET")), &endpoint);
    let error = tavily.search(&json!({"query": "q"})).await.unwrap_err();
    assert!(matches!(error, TavilyError::Unauthorized(401)));
    assert!(!error.to_string().contains("tvly-SECRET"));

    let detail = format!("start{}end", "x".repeat(10_000));
    let (endpoint, _) = fake_tavily(StatusCode::BAD_REQUEST, detail).await;
    let tavily = Tavily::with_endpoint(secrets(Some("tvly-SECRET")), &endpoint);
    let message = tavily
        .extract(&json!({"urls": ["https://example.com"]}))
        .await
        .unwrap_err()
        .to_string();
    assert!(message.starts_with("Tavily extract failed: HTTP 400: start"));
    assert!(message.ends_with("end"));
    assert!(message.len() < MAX_ERROR_DETAIL_BYTES + 100);
}

#[tokio::test]
async fn invalid_json_is_an_error() {
    let (endpoint, _) = fake_tavily(StatusCode::OK, "not json".into()).await;
    let tavily = Tavily::with_endpoint(secrets(Some("k")), &endpoint);
    assert!(matches!(
        tavily.search(&json!({"query": "q"})).await,
        Err(TavilyError::InvalidResponse("search"))
    ));
}

#[test]
fn extract_formatting_prefers_raw_content_and_keeps_both_ends() {
    let page = format!("début{}fin", "é".repeat(5_000));
    let response = TavilyResponse {
        answer: None,
        results: vec![TavilyResult {
            url: "https://example.com".into(),
            title: None,
            content: Some("snippet".into()),
            raw_content: Some(page),
        }],
        failed_results: Vec::new(),
    };

    let text = format_response(&response, true, 1_000, 40_000);
    assert!(text.contains("[1] https://example.com\nhttps://example.com\ndébut"));
    assert!(text.ends_with("fin"));
    assert!(!text.contains("snippet"));
    assert!(text.len() < 1_000 + 200);

    let total = format_response(&response, true, 12_000, 500);
    assert!(total.len() <= 500);
    assert!(total.starts_with(UNTRUSTED_NOTICE));
    assert!(total.ends_with("fin"));
}

#[test]
fn empty_responses_say_so() {
    let text = format_response(&TavilyResponse::default(), false, 2_000, 40_000);
    assert_eq!(text, format!("{UNTRUSTED_NOTICE}\n\nNo results."));
}
