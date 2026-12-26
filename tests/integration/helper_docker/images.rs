//! Cleaning up images against a real daemon (ADR-0031). It removes images
//! that nothing names, so run it only on a daemon made for tests.

use kh_protocol::CleanImages;

use super::*;

fn docker(socket: &str, args: &[&str]) -> String {
    let out = std::process::Command::new("docker")
        .args(["-H", &format!("unix://{socket}")])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn clean(h: &Harness, keep: &[&ImageRef], dry_run: bool) -> (u32, u64, u32) {
    let req = CleanImages {
        keep: keep.iter().map(|i| i.digest().unwrap().clone()).collect(),
        drop: vec![],
        dry_run,
    };
    let OkDetail::ImagesCleaned {
        removed,
        freed_bytes,
        images,
        ..
    } = ok(h, Operation::DockerCleanImages(req))
    else {
        panic!("expected ImagesCleaned");
    };
    (removed, freed_bytes, images)
}

#[test]
#[ignore = "needs a Docker daemon of its own; set KEELHOST_TEST_DOCKER and KEELHOST_TEST_IMAGES=1"]
fn only_images_nobody_needs_go_from_a_real_docker() {
    let socket = std::env::var("KEELHOST_TEST_DOCKER").expect("KEELHOST_TEST_DOCKER");
    if std::env::var("KEELHOST_TEST_IMAGES").is_err() {
        return;
    }
    let h = Harness::start_with(Some(vec![current_uid()]), vec![], |c| {
        c.docker_socket = socket.clone().into();
        c.io_timeout = Duration::from_secs(30);
    });
    let app = format!("i{}", std::process::id());
    let name = AppName::parse(&app).unwrap();
    let make = |n: u64| -> ImageRef {
        let dockerfile = b"FROM scratch\nCOPY data /data\nCMD [\"/data\"]\n";
        let data = vec![n as u8; 3_000_000];
        let files = [
            ("Dockerfile", &dockerfile[..], 0o644),
            ("data", &data[..], 0o755),
        ];
        h.write_context(&app, n, &context_tar(&files));
        match ok(&h, build(&name, n)) {
            OkDetail::ImageBuilt { image, .. } => image,
            other => panic!("expected ImageBuilt, got {other:?}"),
        }
    };
    // Someone else's image on the same server, and one that lost its name.
    let foreign = format!("elsewhere/{app}:1");
    let have = |image: &str| {
        docker(&socket, &["image", "ls", "--all", "--no-trunc", "--quiet"])
            .lines()
            .any(|l| l == image)
    };
    let images: Vec<ImageRef> = (1..=4).map(make).collect();
    let id = |i: usize| images[i].digest().unwrap().as_str().to_owned();
    docker(&socket, &["tag", &id(3), &foreign]);
    // A stopped container still needs its image.
    let holder = format!("holder-{app}");
    docker(&socket, &["create", "--name", &holder, &id(1), "/data"]);

    let before = clean(&h, &[&images[2]], true);
    assert!(have(&id(0)), "a dry run changes nothing");
    let (removed, freed, left) = clean(&h, &[&images[2]], false);
    assert_eq!(removed, before.0, "as many as foretold");
    assert!(freed >= before.1, "at least as much as foretold");
    assert!(removed >= 1 && freed >= 3_000_000, "{removed}, {freed}");
    assert!(left >= 3);
    assert!(!have(&id(0)), "nothing needs the first one");
    assert!(have(&id(1)), "a container has it");
    assert!(have(&id(2)), "the panel keeps it for a rollback");
    assert!(have(&id(3)), "someone else gave it a name");

    docker(&socket, &["rm", &holder]);
    clean(&h, &[], false);
    assert!(!have(&id(1)) && !have(&id(2)));
    assert!(have(&id(3)));
    docker(&socket, &["rmi", &foreign]);
}
