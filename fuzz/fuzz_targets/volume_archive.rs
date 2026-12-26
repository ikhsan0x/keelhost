//! Feeds arbitrary bytes to the reader of volume archives, which come back
//! from a bucket when a backup is restored. It must not panic, and what it
//! accepts must mean the same after it was written again.
#![no_main]

use std::io::{Read, Write};

use keelhost_helper::tar::{Builder, Entries, Entry, Kind};
use libfuzzer_sys::fuzz_target;

/// Entries up to the first problem.
fn read(archive: &[u8]) -> Vec<Entry> {
    let mut entries = Entries::new(archive);
    let mut all = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry() {
        let stored = entry.stored();
        let copied = std::io::copy(&mut entries.input().take(stored), &mut std::io::sink());
        all.push(entry);
        if copied.ok() != Some(stored) || entries.skip_padding(stored).is_err() {
            break;
        }
    }
    all
}

/// No file has a zero byte in its name, so the writer never sees one.
fn possible(entry: &Entry) -> bool {
    let link: &[u8] = match &entry.kind {
        Kind::Symlink { target } => target,
        Kind::HardLink { first } => first,
        _ => &[],
    };
    !entry.name.contains(&0) && !link.contains(&0) && entry.stored() < 1 << 20
}

fuzz_target!(|data: &[u8]| {
    let mut entries = read(data);
    entries.retain(possible);
    let mut again = Builder::new(Vec::new());
    for entry in &entries {
        let stored = entry.stored();
        again.entry(entry).expect("what was read can be written");
        let zeros = vec![0u8; usize::try_from(stored).expect("small")];
        again.out().write_all(&zeros).expect("into memory");
        again.pad(stored).expect("into memory");
    }
    let archive = again.finish().expect("into memory");
    assert_eq!(read(&archive), entries);
});
