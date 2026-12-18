use super::*;
use llm_api::api::parse_tool_arguments;
use serde_json::json;

fn command_args(command: &Command) -> Vec<&str> {
    command.args.iter().map(String::as_str).collect()
}

fn exit(code: i32) -> search_ops::LinesExit {
    search_ops::LinesExit {
        code: Some(code),
        stopped: false,
        stderr: String::new(),
    }
}

#[test]
fn fd_arguments_follow_pi() {
    let command = build_command("*.rs", Path::new("/work"), 10, true);
    assert_eq!(command.program, "fd");
    assert_eq!(
        command_args(&command),
        [
            "--color=never",
            "--hidden",
            "--glob",
            "--max-results",
            "11",
            "--",
            "*.rs",
            "/work"
        ]
    );

    let command = build_command("./src/*.RS", Path::new("/w[1]/"), 10, false);
    assert_eq!(
        command_args(&command),
        [
            "--color=never",
            "--hidden",
            "--no-require-git",
            "--glob",
            "--max-results",
            "11",
            "--full-path",
            "--",
            "/w\\[1\\]/src/*.RS",
            "/w[1]/",
        ]
    );

    let command = build_command("src/*.rs", Path::new("/work"), 10, true);
    assert!(command_args(&command).contains(&"--ignore-case"));
    assert!(command_args(&command).contains(&"/work/src/*.rs"));
    let command = build_command("/abs/*.rs", Path::new("/work"), 10, true);
    assert!(!command_args(&command).contains(&"--ignore-case"));
    assert!(command_args(&command).contains(&"/abs/*.rs"));
}

#[test]
fn results_are_relative_with_limits_and_errors() {
    let root = Path::new("/work");
    let mut results = Results::new(root, 2);
    for line in ["/work/a.rs", "/work/src/", "", "/work/b.rs"] {
        let flow = results.push(line.as_bytes());
        assert_eq!(flow == Flow::Stop, line == "/work/b.rs");
    }
    assert_eq!(
        results.finish(exit(0)).unwrap(),
        "a.rs\nsrc/\n\n[2 results limit reached. Use limit=4 for more, or refine pattern]"
    );

    assert_eq!(
        Results::new(root, 2).finish(exit(0)).unwrap(),
        "No files found matching pattern"
    );
    let failed = search_ops::LinesExit {
        code: Some(1),
        stopped: false,
        stderr: "[fd error]: Search path '/nope' is not a directory.\n".into(),
    };
    assert_eq!(
        Results::new(root, 2).finish(failed),
        Err("[fd error]: Search path '/nope' is not a directory.".into())
    );
}

#[test]
fn schema_matches_pi() {
    let definition = crate::tools::Tool::definition(&Find);
    assert_eq!(definition.name, "find");
    let schema = serde_json::to_value(&definition.parameters).unwrap();
    assert_eq!(schema["required"], json!(["pattern"]));
    assert!(parse_tool_arguments::<FindArgs>(json!({"pattern": "*", "limit": 3})).is_ok());
    assert!(parse_tool_arguments::<FindArgs>(json!({"pattern": 3})).is_err());
}

/// The command against the installed fd, when present.
#[test]
fn finds_files_with_real_fd() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::create_dir_all(root.join("src/nested")).unwrap();
    std::fs::create_dir_all(root.join("pkg/src")).unwrap();
    for file in ["src/a.rs", "src/nested/b.rs", "pkg/src/c.rs", "src/d.txt"] {
        std::fs::write(root.join(file), "").unwrap();
    }
    let run = |pattern: &str| {
        let command = build_command(pattern, root, 100, false);
        let output = std::process::Command::new(&command.program)
            .args(&command.args)
            .current_dir(&command.cwd)
            .output()
            .ok()?;
        let mut results = Results::new(root, 100);
        for line in output.stdout.split(|&byte| byte == b'\n') {
            results.push(line);
        }
        let mut lines: Vec<String> = results
            .finish(exit(output.status.code().unwrap()))
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        lines.sort();
        Some(lines)
    };
    let Some(names) = run("*.rs") else {
        eprintln!("fd is not installed; skipping");
        return;
    };
    assert_eq!(names, ["pkg/src/c.rs", "src/a.rs", "src/nested/b.rs"]);
    assert_eq!(run("src/*.rs").unwrap(), ["src/a.rs"]);
    assert_eq!(run("**/src/*.rs").unwrap(), ["pkg/src/c.rs", "src/a.rs"]);
}
