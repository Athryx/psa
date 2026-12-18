use super::*;
use llm_api::api::parse_tool_arguments;
use serde_json::json;

fn args(value: serde_json::Value) -> GrepArgs {
    parse_tool_arguments(value).unwrap()
}

fn event(kind: &str, path: &str, line: u64, text: &str) -> Vec<u8> {
    json!({"type": kind, "data": {
        "path": {"text": path},
        "lines": {"text": format!("{text}\n")},
        "line_number": line,
    }})
    .to_string()
    .into_bytes()
}

fn exit(code: i32) -> search_ops::LinesExit {
    search_ops::LinesExit {
        code: Some(code),
        stopped: false,
        stderr: String::new(),
    }
}

fn command_args(command: &Command) -> Vec<&str> {
    command.args.iter().map(String::as_str).collect()
}

#[test]
fn ripgrep_arguments_follow_pi() {
    let arguments = args(json!({
        "pattern": "-needle",
        "glob": "!./src/*.rs",
        "ignoreCase": true,
        "literal": true,
        "context": 2.7,
    }));
    let command = build_command(&arguments, Path::new("/work/src"), Path::new("/work"), true);
    assert_eq!(command.program, "rg");
    assert_eq!(command.cwd, Path::new("/work/src"));
    assert_eq!(
        command_args(&command),
        [
            "--no-config",
            "--json",
            "--line-number",
            "--color=never",
            "--hidden",
            "--ignore-case",
            "--fixed-strings",
            "--glob",
            "!src/*.rs",
            "--context",
            "2",
            "--",
            "-needle",
            ".",
        ]
    );

    let command = build_command(
        &args(json!({"pattern": "x"})),
        Path::new("/work/a.rs"),
        Path::new("/work"),
        false,
    );
    assert_eq!(command.cwd, Path::new("/work"));
    assert_eq!(command_args(&command).last(), Some(&"/work/a.rs"));
}

#[test]
fn matches_and_context_format_relative_to_the_searched_directory() {
    let mut collector = Collector::new(&args(json!({"pattern": "x"})), true);
    for line in [
        br#"{"type":"begin","data":{"path":{"text":"./src/a.rs"}}}"#.to_vec(),
        event("context", "./src/a.rs", 1, "before"),
        event("match", "./src/a.rs", 2, "found x\r"),
        b"not json".to_vec(),
    ] {
        assert_eq!(collector.push_event(&line), Flow::Continue);
    }
    assert_eq!(
        collector.finish(exit(0)).unwrap(),
        "src/a.rs-1- before\nsrc/a.rs:2: found x"
    );

    let mut collector = Collector::new(&args(json!({"pattern": "x"})), false);
    collector.push_event(&event("match", "/work/src/a.rs", 3, "x"));
    assert_eq!(collector.finish(exit(0)).unwrap(), "a.rs:3: x");
}

#[test]
fn match_limit_keeps_trailing_context_and_needs_another_match_to_report() {
    let arguments = args(json!({"pattern": "x", "limit": 1, "context": 1}));
    let mut collector = Collector::new(&arguments, true);
    assert_eq!(
        collector.push_event(&event("match", "a", 1, "x1")),
        Flow::Continue
    );
    // The next match falls inside the last match's trailing context.
    assert_eq!(
        collector.push_event(&event("match", "a", 2, "x2")),
        Flow::Stop
    );
    assert_eq!(
        collector.finish(search_ops::LinesExit {
            code: None,
            stopped: true,
            stderr: String::new(),
        }),
        Ok("a:1: x1\na-2- x2\n\n[1 matches limit reached. Use limit=2 for more, or refine pattern]".into())
    );

    // Exactly `limit` matches is not reported as cut off.
    let mut collector = Collector::new(&args(json!({"pattern": "x", "limit": 1})), true);
    collector.push_event(&event("match", "a", 1, "x"));
    assert_eq!(collector.finish(exit(0)).unwrap(), "a:1: x");
}

#[test]
fn long_lines_binary_text_errors_and_empty_results() {
    let mut collector = Collector::new(&args(json!({"pattern": "x"})), true);
    collector.push_event(&event("match", "a", 1, &"é".repeat(600)));
    let bytes = base64::engine::general_purpose::STANDARD.encode(b"bin\xffary");
    let binary = json!({"type": "match", "data": {
        "path": {"bytes": base64::engine::general_purpose::STANDARD.encode(b"b")},
        "lines": {"bytes": bytes},
        "line_number": 2,
    }});
    collector.push_event(binary.to_string().as_bytes());
    let output = collector.finish(exit(0)).unwrap();
    assert!(output.contains(&format!("a:1: {}... [truncated]", "é".repeat(500))));
    assert!(output.contains("b:2: bin\u{fffd}ary"));
    assert!(
        output.ends_with("[Some lines truncated to 500 chars. Use read tool to see full lines]")
    );

    let collector = Collector::new(&args(json!({"pattern": "x"})), true);
    assert_eq!(collector.finish(exit(1)).unwrap(), "No matches found");
    let collector = Collector::new(&args(json!({"pattern": "("})), true);
    let failed = search_ops::LinesExit {
        code: Some(2),
        stopped: false,
        stderr: "regex parse error\n".into(),
    };
    assert_eq!(collector.finish(failed), Err("regex parse error".into()));
}

#[test]
fn schema_uses_pi_argument_names() {
    let definition = crate::tools::Tool::definition(&Grep);
    assert_eq!(definition.name, "grep");
    let schema = serde_json::to_value(&definition.parameters).unwrap();
    assert_eq!(schema["required"], json!(["pattern"]));
    for name in ["path", "glob", "ignoreCase", "literal", "context", "limit"] {
        assert!(schema["properties"].get(name).is_some(), "{name}");
    }
    assert!(parse_tool_arguments::<GrepArgs>(json!({})).is_err());
    assert!(parse_tool_arguments::<GrepArgs>(json!({"pattern": "x", "context": null})).is_err());
}

/// The output parser against the installed ripgrep's real JSON, when present.
#[test]
fn parses_real_ripgrep_output() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir(directory.path().join("src")).unwrap();
    std::fs::write(
        directory.path().join("src/a.rs"),
        "one\nneedle two\nthree\n",
    )
    .unwrap();
    let arguments = args(json!({"pattern": "needle", "context": 1}));
    let command = build_command(&arguments, directory.path(), directory.path(), true);
    let Ok(output) = std::process::Command::new(&command.program)
        .args(&command.args)
        .current_dir(&command.cwd)
        .output()
    else {
        eprintln!("rg is not installed; skipping");
        return;
    };
    let mut collector = Collector::new(&arguments, true);
    for line in output.stdout.split(|&byte| byte == b'\n') {
        collector.push_event(line);
    }
    assert_eq!(
        collector
            .finish(exit(output.status.code().unwrap()))
            .unwrap(),
        "src/a.rs-1- one\nsrc/a.rs:2: needle two\nsrc/a.rs-3- three"
    );
}
