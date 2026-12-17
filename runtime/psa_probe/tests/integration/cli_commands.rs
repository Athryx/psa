use super::*;
use psa::api::probes::CliScope;

/// Runs the real probe binary as a command shim: the call travels over the
/// probe's unix socket and the server connection, and the server answers that
/// it knows no such scope.
#[tokio::test]
async fn scoped_commands_reach_the_server_and_unknown_callers_are_refused() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let harness = Harness::start().await;
        let probe = harness.handle().await;

        let scope = CliScope {
            id: "unregistered-scope".into(),
            commands: vec!["greet".into()],
        };
        let script = r#"
            case ":$PATH:" in *":$PSA_CLI_BIN:"*) ;; *) echo "scope bin missing from PATH"; exit 9;; esac
            test -S "$PSA_CLI_SOCKET" || { echo "socket missing"; exit 9; }
            test -L "$PSA_CLI_BIN/greet" || { echo "link missing"; exit 9; }
            echo "$PSA_CLI_BIN" > bin-path
            greet --name world < /dev/null
            echo "status=$?"
            command -v other || echo "other not linked"
        "#;
        let command = Command::new("sh", harness.dir.path())
            .args(["-c", script])
            .cli(scope);
        let (stdout, stderr, status) = collect(probe.spawn(command).await.unwrap()).await;
        let stdout = String::from_utf8(stdout).unwrap();
        let stderr = String::from_utf8(stderr).unwrap();
        assert_eq!(status.unwrap().code, Some(0), "{stdout}{stderr}");
        assert!(stdout.contains("status=127"), "{stdout}{stderr}");
        assert!(stdout.contains("other not linked"), "{stdout}");
        assert!(
            stderr.contains("greet: command is not available to this agent"),
            "{stderr}"
        );

        let bin = std::fs::read_to_string(harness.dir.path().join("bin-path")).unwrap();
        let bin = std::path::Path::new(bin.trim());
        assert!(!bin.exists(), "scope directory outlived its command");

        harness.stop().await;
    })
    .await
    .unwrap();
}

/// A process the probe did not spawn gets the same refusal, even when it uses
/// the probe's socket and a shim link directly.
#[tokio::test]
async fn callers_outside_any_scope_get_the_unavailable_error() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let harness = Harness::start().await;
        let probe = harness.handle().await;

        let scope = CliScope {
            id: "held-open".into(),
            commands: vec!["greet".into()],
        };
        let command = Command::new("sh", harness.dir.path())
            .args(["-c", r#"echo "$PSA_CLI_BIN $PSA_CLI_SOCKET"; read line"#])
            .cli(scope);
        let mut call = probe.spawn(command).await.unwrap();
        let line = loop {
            match call.next_event().await.unwrap() {
                Event::Data { stream: 1, bytes } => break String::from_utf8(bytes).unwrap(),
                Event::Started { .. } => {}
                event => panic!("unexpected event {event:?}"),
            }
        };
        let (bin, socket) = line.trim().split_once(' ').unwrap();

        let output = tokio::process::Command::new(format!("{bin}/greet"))
            .env("PSA_CLI_BIN", bin)
            .env("PSA_CLI_SOCKET", socket)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(127));
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("greet: command is not available to this agent"),
            "{output:?}"
        );

        drop(call);
        harness.stop().await;
    })
    .await
    .unwrap();
}
