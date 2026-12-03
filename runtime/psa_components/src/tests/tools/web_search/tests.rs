use super::*;
use llm_api::api::parse_tool_arguments;
use serde_json::json;

fn parse(value: serde_json::Value) -> Result<WebSearchArgs, String> {
    parse_tool_arguments(value).map_err(|error| error.to_string())
}

#[test]
fn schema_requires_only_the_query() {
    let definition = WebSearch::definition();
    assert_eq!(definition.name, "web_search");
    assert_eq!(definition.strict, Some(false));
    let parameters = serde_json::to_value(&definition.parameters).unwrap();
    assert_eq!(parameters["required"], json!(["query"]));
    assert_eq!(parameters["additionalProperties"], json!(false));
    assert_eq!(
        parameters["properties"]["max_results"]["maximum"],
        json!(20)
    );
}

#[test]
fn rejects_missing_unknown_and_mistyped_arguments() {
    assert!(parse(json!({})).is_err());
    assert!(parse(json!({"query": "q", "other": 1})).is_err());
    assert!(parse(json!({"query": "q", "topic": "sports"})).is_err());
    assert!(parse(json!({"query": "q", "include_domains": [1]})).is_err());
    assert!(parse(json!({"query": 1})).is_err());
}

#[test]
fn validation_applies_defaults_and_bounds() {
    let mut arguments = parse(json!({"query": "  rust  "})).unwrap();
    arguments.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&arguments).unwrap(),
        json!({"query": "rust", "max_results": 5})
    );

    let mut full = parse(json!({
        "query": "q", "max_results": 20, "search_depth": "advanced", "topic": "news",
        "time_range": "week", "include_answer": true, "include_domains": ["docs.rs"],
        "exclude_domains": ["example.com"]
    }))
    .unwrap();
    full.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&full).unwrap()["search_depth"],
        json!("advanced")
    );

    for invalid in [
        json!({"query": "   "}),
        json!({"query": "q", "max_results": 0}),
        json!({"query": "q", "max_results": 21}),
        json!({"query": "q", "include_domains": vec!["a.com"; 21]}),
    ] {
        assert!(parse(invalid).unwrap().validate().is_err());
    }
}
