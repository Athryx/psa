use super::*;
use std::os::unix::fs::PermissionsExt;

async fn write(handle: &ProbeHandle, path: &std::path::Path, contents: &[u8]) {
    let call = handle.write_file(path, false).await.unwrap();
    call.sender.write(0, contents).await.unwrap();
    call.sender.close_stdin().await.unwrap();
    collect(call).await;
}

fn leftover_temporaries(directory: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with(".psa-write-"))
        .collect()
}

#[tokio::test]
async fn listings_larger_than_one_message_arrive_in_batches() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let harness = Harness::start().await;
        let handle = harness.handle().await;
        let directory = harness.dir.path().join("wide");
        std::fs::create_dir(&directory).unwrap();
        // About 3 MB once JSON escapes the control characters.
        let names: Vec<_> = (0..2500)
            .map(|index| format!("{index:04}{}", "\u{1}".repeat(200)))
            .collect();
        for name in &names {
            std::fs::File::create(directory.join(name)).unwrap();
        }

        let entries = handle.list_dir(&directory).await.unwrap();

        let listed: Vec<_> = entries.into_iter().map(|entry| entry.name).collect();
        assert_eq!(listed, names);
        // The connection survives for later operations.
        assert!(
            !handle
                .list_dir(harness.dir.path())
                .await
                .unwrap()
                .is_empty()
        );
        harness.stop().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn whole_file_writes_replace_the_target_only_when_complete() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let harness = Harness::start().await;
        let handle = harness.handle().await;
        let directory = harness.dir.path().join("files");
        std::fs::create_dir(&directory).unwrap();
        let file = directory.join("file");
        let link = directory.join("link");
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();

        // An abandoned transfer leaves the original and no temporary behind.
        let call = handle.write_file(&link, false).await.unwrap();
        call.sender.write(0, b"partial").await.unwrap();
        drop(call);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !leftover_temporaries(&directory).is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "temporary file left behind"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"old");

        write(&handle, &link, b"new").await;

        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o640);
        assert!(leftover_temporaries(&directory).is_empty());

        // Non-regular targets are still written in place.
        write(&handle, std::path::Path::new("/dev/null"), b"discarded").await;
        assert!(!std::fs::metadata("/dev/null").unwrap().is_file());
        harness.stop().await;
    })
    .await
    .unwrap();
}
