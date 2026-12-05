use super::*;

fn entry(name: String) -> DirectoryEntry {
    DirectoryEntry {
        name,
        kind: "directory".into(),
        size: u64::MAX,
    }
}

#[test]
fn listings_are_split_into_bounded_batches_in_order() {
    // Control characters escape to six bytes each, the worst JSON expansion.
    let entries: Vec<_> = (0..2500)
        .map(|index| entry(format!("{index:04}{}", "\u{1}".repeat(200))))
        .collect();

    let batches = batch_entries(entries.clone()).unwrap();

    assert!(batches.len() > 1);
    for batch in &batches {
        let event = serde_json::to_vec(&Event::Entries {
            entries: batch.clone(),
        })
        .unwrap();
        assert!(event.len() <= ENTRIES_BATCH_BYTES + 1024);
    }
    let names: Vec<_> = batches
        .into_iter()
        .flatten()
        .map(|entry| entry.name)
        .collect();
    let expected: Vec<_> = entries.into_iter().map(|entry| entry.name).collect();
    assert_eq!(names, expected);
}

#[test]
fn empty_listings_have_no_batches() {
    assert!(batch_entries(Vec::new()).unwrap().is_empty());
}

#[tokio::test]
async fn only_regular_or_missing_targets_are_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("file");
    std::fs::write(&file, "x").unwrap();

    assert!(is_replaceable(&file).await.unwrap());
    assert!(
        is_replaceable(&directory.path().join("missing"))
            .await
            .unwrap()
    );
    assert!(!is_replaceable(Path::new("/dev/null")).await.unwrap());
}
