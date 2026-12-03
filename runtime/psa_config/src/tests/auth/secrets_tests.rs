use super::*;

#[test]
fn parses_secrets_alongside_providers_and_psa_keys() {
    let text = "[psa]\nprobe_key = 'p'\n\n[openrouter]\napi_key = 'or'\n\n[secrets]\ntavily_api_key = 'tvly-1'\nother_2 = 'x'\n";
    let secrets = parse_secrets(text).unwrap();
    assert_eq!(secrets.len(), 2);
    assert_eq!(secrets["tavily_api_key"], "tvly-1");
    assert_eq!(secrets["other_2"], "x");
    // Providers still parse with a `[secrets]` table present.
    assert_eq!(parse_provider_credentials(text).unwrap().len(), 1);
}

#[test]
fn missing_secrets_table_is_empty() {
    assert!(parse_secrets("").unwrap().is_empty());
    assert!(
        parse_secrets("[psa]\nprobe_key = 'p'\n")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn rejects_malformed_secrets() {
    for text in [
        "secrets = 'x'\n",
        "[secrets]\ntavily_api_key = 1\n",
        "[secrets]\ntavily_api_key = '  '\n",
        "[secrets]\ntavily_api_key = \"a\\nb\"\n",
        "[secrets]\nTavily = 'x'\n",
        "[secrets]\n'bad-name' = 'x'\n",
        "[secrets.nested]\nkey = 'x'\n",
    ] {
        assert!(
            matches!(parse_secrets(text), Err(AuthFileError::Invalid)),
            "{text}"
        );
    }
}

#[test]
fn applying_secrets_preserves_other_content() {
    let original = "# keep\n[openrouter]\napi_key = 'or' # comment\n";
    let mut document = parse_document(original).unwrap();

    apply_secret(&mut document, "tavily_api_key", Some("tvly-1")).unwrap();
    let text = document.to_string();
    assert!(text.starts_with(original));
    assert_eq!(parse_secrets(&text).unwrap()["tavily_api_key"], "tvly-1");

    apply_secret(&mut document, "tavily_api_key", Some("tvly-2")).unwrap();
    assert_eq!(
        parse_secrets(&document.to_string()).unwrap()["tavily_api_key"],
        "tvly-2"
    );

    apply_secret(&mut document, "tavily_api_key", None).unwrap();
    assert_eq!(document.to_string(), original);
    // Removing a secret that is not there changes nothing.
    apply_secret(&mut document, "tavily_api_key", None).unwrap();
    assert_eq!(document.to_string(), original);
}

#[test]
fn applying_invalid_secrets_changes_nothing() {
    let mut document = parse_document("[secrets]\nkept = 'x'\n").unwrap();
    for (name, value) in [
        ("Bad", Some("x")),
        ("", Some("x")),
        ("ok", Some(" ")),
        ("ok", Some("a\nb")),
        ("Bad", None),
    ] {
        assert!(apply_secret(&mut document, name, value).is_err());
    }
    assert_eq!(document.to_string(), "[secrets]\nkept = 'x'\n");

    let mut not_a_table = parse_document("secrets = 1\n").unwrap();
    assert!(apply_secret(&mut not_a_table, "ok", Some("x")).is_err());
}
