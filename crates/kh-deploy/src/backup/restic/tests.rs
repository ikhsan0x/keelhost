#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use tokio::sync::mpsc::channel;

use super::*;

/// A process that stands in for restic.
fn script(text: &str, dir: &Path) -> Command {
    let mut c = Command::new("/bin/sh");
    c.args(["-c", text]).current_dir(dir);
    c
}

fn data(bytes: &[u8]) -> Piece {
    Piece::Data(bytes.to_vec())
}

#[tokio::test]
async fn everything_that_is_fed_arrives() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = channel(2);
    let big = vec![7u8; 300_000];
    let sender = tokio::spawn(async move {
        tx.send(data(&big)).await.unwrap();
        tx.send(data(b"last")).await.unwrap();
        tx.send(Piece::End).await.unwrap();
        // Still open: only the mark ends the input.
        tx.closed().await;
    });
    let out = feed(script("cat > got; echo done", dir.path()), rx).await;
    assert_eq!(out.unwrap(), "done\n");
    let got = std::fs::read(dir.path().join("got")).unwrap();
    assert_eq!(got.len(), 300_004);
    assert!(got.ends_with(b"last"));
    sender.await.unwrap();
}

/// What a real restic would do at the end of its input, wherever that is,
/// is to store a snapshot. So it must not live to see the end.
#[tokio::test]
async fn an_input_that_breaks_off_never_looks_complete() {
    const SAVE: &str = "echo begun > begun; cat > got; echo stored > stored";
    let dir = tempfile::tempdir().unwrap();
    let begun = || dir.path().join("begun").exists();
    let settle = || tokio::time::sleep(Duration::from_millis(200));

    // The helper failed.
    let (tx, rx) = channel(2);
    let feeding = tokio::spawn(feed(script(SAVE, dir.path()), rx));
    tx.send(data(b"half")).await.unwrap();
    while !begun() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(tx);
    let failed = feeding.await.unwrap();
    assert!(
        matches!(failed, Err(BackupError::Interrupted)),
        "{failed:?}"
    );
    settle().await;
    assert!(!dir.path().join("stored").exists());

    // The panel stops, or restic takes too long.
    std::fs::remove_file(dir.path().join("begun")).unwrap();
    let (tx, rx) = channel(2);
    tx.send(data(b"half")).await.unwrap();
    let late = within(
        Duration::from_millis(500),
        feed(script(SAVE, dir.path()), rx),
    )
    .await;
    assert!(matches!(late, Err(BackupError::Timeout(_))), "{late:?}");
    assert!(begun());
    settle().await;
    assert!(!dir.path().join("stored").exists());
}

#[tokio::test]
async fn a_restic_that_ends_early_never_counts_as_done() {
    let dir = tempfile::tempdir().unwrap();
    for (text, expected) in [
        ("echo 'Fatal: no space' >&2; exit 1", "Fatal: no space"),
        ("exit 0", "restic stopped before it had read everything"),
        (
            "head -c 9 > /dev/null; exit 0",
            "restic stopped before it had read everything",
        ),
    ] {
        let (tx, rx) = channel(2);
        let sender = tokio::spawn(async move {
            // Until nobody listens any more.
            while tx.send(data(&[1; 60_000])).await.is_ok() {}
        });
        let failed = feed(script(text, dir.path()), rx).await;
        assert!(
            matches!(&failed, Err(BackupError::Restic(m)) if m == expected),
            "{text}: {failed:?}"
        );
        sender.await.unwrap();
    }
}

#[tokio::test]
async fn output_ends_with_a_mark_only_if_restic_ended_well() {
    let dir = tempfile::tempdir().unwrap();
    let collect = |text: &str| {
        let (tx, mut rx) = channel(2);
        let pouring = tokio::spawn(pour(script(text, dir.path()), tx));
        async move {
            let (mut got, mut ended) = (Vec::new(), false);
            while let Some(piece) = rx.recv().await {
                match piece {
                    Piece::Data(d) => got.extend(d),
                    Piece::End => ended = true,
                }
            }
            (got.len(), ended, pouring.await.unwrap())
        }
    };
    let (len, ended, result) = collect("head -c 200000 /dev/zero").await;
    assert_eq!((len, ended), (200_000, true));
    result.unwrap();
    let (len, ended, result) = collect("head -c 100 /dev/zero; echo broken >&2; exit 1").await;
    assert_eq!((len, ended), (100, false));
    assert!(matches!(result, Err(BackupError::Restic(m)) if m == "broken"));

    // Nobody listens: restic is stopped, however long it would go on.
    let (tx, rx) = channel(2);
    drop(rx);
    let text = "head -c 100 /dev/zero; exec sleep 60";
    let stopped = tokio::time::timeout(Duration::from_secs(5), pour(script(text, dir.path()), tx));
    let stopped = stopped.await.expect("it must not wait");
    assert!(matches!(stopped, Err(BackupError::Interrupted)));
}
