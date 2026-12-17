use super::*;

#[test]
fn stat_fields_follow_the_last_parenthesis() {
    let stat = parse_stat("42 (a (b) c) S 7 42 40 0 -1").unwrap();
    assert_eq!(stat.parent, 7);
    assert_eq!(stat.group, 42);
    assert_eq!(stat.session, 40);
    assert!(parse_stat("42 (truncated").is_none());
}

#[tokio::test]
async fn descendants_resolve_to_the_nearest_registered_ancestor() {
    let scopes = Arc::new(Scopes::default());
    let own = std::process::id();
    assert!(scopes.resolve(own).await.is_none());

    // The test process's parent stands in for a spawned bash.
    let parent = read_stat(own).await.unwrap().parent;
    let guard = scopes.insert(
        parent,
        CliScope {
            id: "scope".into(),
            commands: vec!["tool".into()],
        },
    );
    let scope = scopes.resolve(own).await.unwrap();
    assert_eq!(scope.id, "scope");
    assert_eq!(scope.root, parent);

    drop(guard);
    assert!(scopes.resolve(own).await.is_none());
}

#[tokio::test]
async fn scope_directories_link_each_command_and_reject_bad_names() {
    let parent = tempfile::tempdir().unwrap();
    let executable = Path::new("/bin/true");
    let scope = CliScope {
        id: "scope-1".into(),
        commands: vec!["first".into(), "second.py".into()],
    };
    let directory = ScopeDirectory::create(parent.path(), executable, &scope)
        .await
        .unwrap();
    for name in ["first", "second.py"] {
        let link = tokio::fs::read_link(directory.bin.join(name))
            .await
            .unwrap();
        assert_eq!(link, executable);
    }
    let bin = directory.bin.clone();
    directory.remove().await;
    assert!(!bin.exists());

    for (id, command) in [("bad/id", "ok"), ("ok", "../escape"), ("ok", ".hidden")] {
        let scope = CliScope {
            id: id.into(),
            commands: vec![command.into()],
        };
        let error = ScopeDirectory::create(parent.path(), executable, &scope).await;
        assert_eq!(error.err().unwrap().kind(), io::ErrorKind::InvalidInput);
    }
}
