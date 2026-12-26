//! A volume with a real container that never stops writing (ADR-0023):
//! the copy holds one moment, and the app goes on from there after a
//! restore.

use std::os::unix::fs::MetadataExt;

use keelhost_helper::tar::{Entries, Kind};
use kh_deploy::HelperClient;
use kh_deploy::volumes::{Exported, PIECES, Piece, VolumeTransfer};
use kh_protocol::{EnsureVolume, MountPath, VolumeKind};
use tokio::sync::mpsc::channel;

use super::*;

/// Counts in two files, always `a` first, so at any one moment `a` is
/// equal to `c` or one ahead. `bulk` lies between them in the archive.
const COUNTER_C: &str = r#"
#include <fcntl.h>
#include <string.h>
#include <unistd.h>

int main(void) {
    static char block[1 << 20];
    unsigned long long n = 0;
    if (chdir("/data")) return 1;
    int a = open("a", O_RDWR | O_CREAT, 0600), c = open("c", O_RDWR | O_CREAT, 0600);
    if (a < 0 || c < 0) return 2;
    if (pread(c, &n, 8, 0) == 8) {
        int r = open("resumed", O_WRONLY | O_CREAT | O_TRUNC, 0644);
        if (r < 0 || write(r, &n, 8) != 8) return 3;
        close(r);
    } else {
        int b = open("bulk", O_WRONLY | O_CREAT, 0644);
        for (int i = 0; i < 24; i++) {
            memset(block, i + 1, sizeof block);
            if (write(b, block, sizeof block) != sizeof block) return 4;
        }
        close(b);
    }
    for (;;) {
        n++;
        if (pwrite(a, &n, 8, 0) != 8 || pwrite(c, &n, 8, 0) != 8) return 5;
        usleep(20);
    }
}
"#;

fn number(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().unwrap())
}

/// The two counters in an archive, and the owner its files have there.
fn counters(archive: &[u8]) -> (u64, u64, u32) {
    let mut entries = Entries::new(archive);
    let (mut a, mut c, mut uid) = (None, None, None);
    while let Some(entry) = entries.next_entry().unwrap() {
        let stored = entry.stored();
        let mut data = vec![0u8; usize::try_from(stored).unwrap()];
        entries.input().read_exact(&mut data).unwrap();
        entries.skip_padding(stored).unwrap();
        match (entry.name.as_slice(), &entry.kind) {
            (b"a", Kind::File { .. }) => (a, uid) = (Some(number(&data)), Some(entry.uid)),
            (b"c", Kind::File { .. }) => c = Some(number(&data)),
            _ => {}
        }
    }
    (a.unwrap(), c.unwrap(), uid.unwrap())
}

async fn export(client: &HelperClient, app: &AppName) -> (Vec<u8>, Exported) {
    let (send, mut receive) = channel(PIECES);
    let read = async {
        let mut all = Vec::new();
        while let Some(piece) = receive.recv().await {
            match piece {
                Piece::Data(d) => all.extend(d),
                Piece::End => return all,
            }
        }
        panic!("the export broke off")
    };
    let (exported, all) = tokio::join!(client.export(app, send), read);
    (all, exported.unwrap())
}

async fn import(client: &HelperClient, app: &AppName, delete_first: bool, archive: &[u8]) {
    let (send, receive) = channel(PIECES);
    let write = async {
        for piece in archive.chunks(50_000) {
            send.send(Piece::Data(piece.to_vec())).await.unwrap();
        }
        send.send(Piece::End).await.unwrap();
    };
    let (imported, ()) = tokio::join!(client.import(app, delete_first, receive), write);
    imported.unwrap();
}

fn counter_image(h: &Harness, name: &AppName) -> ImageRef {
    let src = tempfile::tempdir().unwrap();
    let (code, bin) = (src.path().join("counter.c"), src.path().join("counter"));
    std::fs::write(&code, COUNTER_C).unwrap();
    let cc = std::process::Command::new("gcc")
        .args(["-static", "-O2", "-o"])
        .args([&bin, &code])
        .status()
        .unwrap();
    assert!(cc.success(), "gcc -static failed");
    let dockerfile = b"FROM scratch\nCOPY counter /counter\nUSER 1000:1000\nCMD [\"/counter\"]\n";
    let files: [(&str, &[u8], u32); 2] = [
        ("Dockerfile", dockerfile, 0o644),
        ("counter", &std::fs::read(&bin).unwrap(), 0o755),
    ];
    h.write_context(name.as_str(), 1, &context_tar(&files));
    match ok(h, build(name, 1)) {
        OkDetail::ImageBuilt { image, .. } => image,
        other => panic!("expected ImageBuilt, got {other:?}"),
    }
}

#[test]
#[ignore = "needs root, loop devices, mkfs.ext4, gcc and a Docker daemon; \
            set KEELHOST_TEST_DOCKER and KEELHOST_TEST_VOLUMES=1 and pass --ignored"]
fn a_backup_of_a_busy_volume_holds_one_moment_and_comes_back() {
    let env = VolumeHost::start();
    let h = &env.h;
    let app = format!("b{}", std::process::id());
    let name = AppName::parse(&app).unwrap();
    let ensure = EnsureVolume {
        app: name.clone(),
        kind: VolumeKind::App,
        size_mib: 128,
    };
    ok(h, Operation::VolumeEnsure(ensure));
    ok(
        h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );
    let mut run = run_app(&app, counter_image(h, &name), 8080, 29874);
    run.volume = Some(MountPath::parse("/data").unwrap());
    ok(h, Operation::DockerRunApp(run));
    let target = AppDeployment {
        app: name.clone(),
        deployment: 1,
    };
    let mount = env.volumes.dir.join("mnt").join(&app);
    let data = mount.join("data");
    let count = || number(&std::fs::read(data.join("c")).unwrap());
    let counts_on = || {
        let before = count();
        let end = Instant::now() + Duration::from_secs(10);
        while count() <= before + 100 {
            assert!(Instant::now() < end, "the app does not go on");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let end = Instant::now() + Duration::from_secs(60);
    while !std::fs::metadata(data.join("c")).is_ok_and(|m| m.len() == 8) {
        assert!(Instant::now() < end, "the app does not count");
        std::thread::sleep(Duration::from_millis(100));
    }
    counts_on();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let client = HelperClient::new(h.helper_socket.clone(), Duration::from_secs(60));
    let mut first = None;
    for _ in 0..10 {
        let (archive, exported) = runtime.block_on(export(&client, &name));
        assert!(exported.consistent && exported.left_out.count == 0);
        assert_eq!(exported.files, 3);
        let (a, c, uid) = counters(&archive);
        assert!(a == c || a == c + 1, "a={a} c={c}: not one moment");
        assert_eq!(uid, 1000, "owners are the container's");
        counts_on();
        first.get_or_insert((archive, c));
    }
    let (archive, saved) = first.unwrap();

    // Not while the app runs.
    let (send, receive) = channel(1);
    send.try_send(Piece::Data(archive[..512].to_vec())).unwrap();
    let refused = runtime.block_on(client.import(&name, true, receive));
    assert!(!refused.unwrap_err().begun);

    for delete_first in [false, true] {
        ok(h, Operation::DockerStopApp(target.clone()));
        assert!(count() > saved + 100);
        std::fs::write(data.join("later"), "x").unwrap();
        runtime.block_on(import(&client, &name, delete_first, &archive));
        assert_eq!(count(), saved);
        assert!(!data.join("later").exists());
        assert!(!mount.join(".restore").exists());
        let bulk = std::fs::read(data.join("bulk")).unwrap();
        assert!(bulk.len() == 24 << 20 && bulk[bulk.len() - 1] == 24);
        let root = std::fs::metadata(&data).unwrap();
        let mine = std::fs::metadata(data.join("a")).unwrap();
        assert_eq!(root.mode() & 0o7777, 0o1777);
        assert_eq!(
            (mine.uid(), mine.gid()),
            (root.uid() + 1000, root.gid() + 1000)
        );

        // The app finds its files and goes on from the saved count.
        ok(h, Operation::DockerStartApp(target.clone()));
        assert!(wait_for(&data.join("resumed"), Duration::from_secs(30)));
        counts_on();
        let resumed = number(&std::fs::read(data.join("resumed")).unwrap());
        assert_eq!(resumed, saved);
    }

    ok(h, Operation::DockerRemoveAppContainer(target));
    env.stop();
    let umount = std::process::Command::new("umount").arg(&mount).status();
    assert!(umount.unwrap().success());
}
