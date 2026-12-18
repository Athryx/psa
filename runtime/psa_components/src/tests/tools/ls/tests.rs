use super::*;
use llm_api::api::parse_tool_arguments;
use serde_json::json;

fn entry(name: &str, kind: &str) -> DirectoryEntry {
    DirectoryEntry {
        name: name.into(),
        kind: kind.into(),
        size: 0,
    }
}

#[test]
fn listings_sort_case_insensitively_and_mark_directories() {
    let entries = vec![
        entry("b.txt", "file"),
        entry("Src", "directory"),
        entry(".git", "directory"),
        entry("a.txt", "file"),
        entry("link", "symlink"),
    ];
    assert_eq!(
        format_listing(entries, DEFAULT_LIMIT),
        ".git/\na.txt\nb.txt\nlink\nSrc/"
    );
    assert_eq!(
        format_listing(Vec::new(), DEFAULT_LIMIT),
        "(empty directory)"
    );
}

#[test]
fn entry_and_byte_limits_add_pi_notices() {
    let entries = (0..3)
        .map(|index| entry(&format!("f{index}"), "file"))
        .collect();
    assert_eq!(
        format_listing(entries, 2),
        "f0\nf1\n\n[2 entries limit reached. Use limit=4 for more]"
    );

    let long = "n".repeat(200);
    let entries = (0..400)
        .map(|index| entry(&format!("{index:03}{long}"), "file"))
        .collect();
    let listing = format_listing(entries, DEFAULT_LIMIT);
    assert!(listing.ends_with("\n\n[50.0KB limit reached]"));
}

#[test]
fn schema_and_arguments_match_pi() {
    let definition = crate::tools::Tool::definition(&Ls);
    assert_eq!(definition.name, "ls");
    let schema = serde_json::to_value(&definition.parameters).unwrap();
    assert!(
        schema
            .get("required")
            .is_none_or(|required| required == &json!([]))
    );
    assert_eq!(schema["properties"]["limit"]["type"], "integer");
    for value in [json!({}), json!({"path": "src", "limit": 2.5})] {
        assert!(parse_tool_arguments::<LsArgs>(value).is_ok());
    }
    for value in [
        json!({"path": 1}),
        json!({"limit": null}),
        json!({"limit": "2"}),
    ] {
        assert!(parse_tool_arguments::<LsArgs>(value).is_err());
    }
}
