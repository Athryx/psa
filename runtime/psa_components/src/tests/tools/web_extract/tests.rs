use super::*;
use llm_api::api::parse_tool_arguments;
use serde_json::json;

fn parse(value: serde_json::Value) -> Result<WebExtractArgs, String> {
    parse_tool_arguments(value).map_err(|error| error.to_string())
}

#[test]
fn schema_requires_urls() {
    let definition = WebExtract::definition();
    assert_eq!(definition.name, "web_extract");
    let parameters = serde_json::to_value(&definition.parameters).unwrap();
    assert_eq!(parameters["required"], json!(["urls"]));
    assert_eq!(parameters["properties"]["urls"]["maxItems"], json!(5));
    assert!(parse(json!({})).is_err());
    assert!(parse(json!({"urls": ["https://a.com"], "other": 1})).is_err());
    assert!(parse(json!({"urls": ["https://a.com"], "extract_depth": "deep"})).is_err());
}

#[test]
fn validation_accepts_only_web_urls_within_bounds() {
    let valid =
        parse(json!({"urls": ["https://a.com/x", "http://b.org"], "extract_depth": "advanced"}))
            .unwrap();
    valid.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&valid).unwrap(),
        json!({"urls": ["https://a.com/x", "http://b.org"], "extract_depth": "advanced"})
    );

    for invalid in [
        json!({"urls": []}),
        json!({"urls": vec!["https://a.com"; 6]}),
        json!({"urls": ["file:///etc/passwd"]}),
        json!({"urls": ["relative/path"]}),
        json!({"urls": ["https://a.com", "ftp://b.com"]}),
    ] {
        assert!(parse(invalid).unwrap().validate().is_err());
    }
}
