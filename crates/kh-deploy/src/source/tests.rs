use std::process::Command;

use super::*;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

/// A repository with a Dockerfile, a site, a dotfile and a symlink.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    git(r, &["init", "-q"]);
    std::fs::create_dir(r.join("docker")).unwrap();
    std::fs::write(
        r.join("docker/web.Dockerfile"),
        "FROM nginx:1.27\nCOPY . /usr/share/nginx/html\n",
    )
    .unwrap();
    std::fs::write(
        r.join("bad.Dockerfile"),
        "FROM alpine\nADD http://169.254.169.254/ /m\n",
    )
    .unwrap();
    std::fs::write(r.join("index.html"), "<h1>hi</h1>").unwrap();
    std::fs::write(r.join(".env"), "SECRET=1").unwrap();
    std::os::unix::fs::symlink("/etc/passwd", r.join("passwd")).unwrap();
    std::os::unix::fs::symlink("docker", r.join("linked")).unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "init"]);
    dir
}

fn fetcher(work: &Path) -> GitFetcher {
    GitFetcher::new(GitConfig {
        git: PathBuf::from("git"),
        work_dir: work.join("checkouts"),
        ..GitConfig::default()
    })
}

fn request(work: &Path, kind: ContextKind) -> FetchRequest {
    FetchRequest {
        url: GitUrl::parse("https://git.example.com/a/b.git").unwrap(),
        branch: "main".into(),
        access: None,
        kind,
        dest: work.join("builds/blog/3.tar"),
    }
}

/// Clone arguments for a local repository: same locked config, but the
/// file transport instead of https (tests have no network).
fn local_clone(source: &Path) -> impl FnOnce(&Path) -> Vec<OsString> + '_ {
    move |dest| {
        let mut args: Vec<OsString> = locked_config().into_iter().map(OsString::from).collect();
        for a in [
            "-c",
            "protocol.file.allow=always",
            "clone",
            "--depth=1",
            "--single-branch",
            "--no-tags",
            "--quiet",
            "--branch",
            "main",
            "--",
        ] {
            args.push(a.into());
        }
        args.push(format!("file://{}", source.display()).into());
        args.push(dest.into());
        args
    }
}

/// Names in a tar (ustar name field only; the test trees have short names).
fn tar_names(tar: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 512 <= tar.len() && tar[i..i + 512].iter().any(|b| *b != 0) {
        let h = &tar[i..i + 512];
        let name: Vec<u8> = h[..100].iter().take_while(|b| **b != 0).copied().collect();
        let size_field: String = h[124..135].iter().map(|b| char::from(*b)).collect();
        let size = usize::from_str_radix(size_field.trim_matches(char::from(0)), 8).unwrap();
        out.push(String::from_utf8(name).unwrap());
        i += 512 + size.div_ceil(512) * 512;
    }
    out
}

#[tokio::test]
async fn dockerfile_repository_is_packed_with_its_commit() {
    let src = repo();
    let work = tempfile::tempdir().unwrap();
    let f = fetcher(work.path());
    let req = request(
        work.path(),
        ContextKind::Dockerfile("docker/web.Dockerfile".into()),
    );
    let got = f
        .clone_and_pack(&req, local_clone(src.path()))
        .await
        .unwrap();
    assert_eq!(got.commit.len(), 40);
    assert_eq!(got.context.dockerfile, "docker/web.Dockerfile");
    assert_eq!(got.context.packed.skipped_links, 2);
    let tar = std::fs::read(&req.dest).unwrap();
    let names = tar_names(&tar);
    assert!(names.contains(&".env".to_owned()), "{names:?}");
    assert!(
        names.contains(&"docker/web.Dockerfile".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.iter().any(|n| n.starts_with(".git/") || n == ".git/"),
        "{names:?}"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&req.dest).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    // The checkout itself is gone.
    assert_eq!(
        std::fs::read_dir(work.path().join("checkouts"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn a_token_leaves_no_trace_in_the_checkout_or_the_build() {
    let src = repo();
    let work = tempfile::tempdir().unwrap();
    let f = fetcher(work.path());
    let mut req = request(work.path(), ContextKind::StaticSite);
    let token = "s3cret-token-value";
    req.access = Some(RepoAccess::parse(&req.url, None, token).unwrap());
    let kept = work.path().join("kept");
    let clone = local_clone(src.path())(&kept);
    let remote = Remote::new(&req.url, req.access.as_ref());
    f.git(&clone, work.path(), Some(remote)).await.unwrap();
    let encoded = req.access.as_ref().unwrap().env(req.url.as_str())[2]
        .1
        .rsplit(' ')
        .next()
        .unwrap()
        .to_owned();
    f.clone_and_pack(&req, local_clone(src.path()))
        .await
        .unwrap();
    let mut files = vec![kept];
    let mut looked = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else if path.symlink_metadata().unwrap().is_file() {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            assert!(
                !text.contains(token) && !text.contains(&encoded),
                "{path:?}"
            );
            looked += 1;
        }
    }
    assert!(looked > 5, "looked at {looked} files");
    let tar = String::from_utf8_lossy(&std::fs::read(&req.dest).unwrap()).into_owned();
    assert!(!tar.contains(token) && !tar.contains(&encoded));
}

#[tokio::test]
async fn static_sites_get_a_generated_dockerfile_and_no_dotfiles() {
    let src = repo();
    let work = tempfile::tempdir().unwrap();
    let f = fetcher(work.path());
    let req = request(work.path(), ContextKind::StaticSite);
    let got = f
        .clone_and_pack(&req, local_clone(src.path()))
        .await
        .unwrap();
    assert_eq!(got.context.dockerfile, STATIC_DOCKERFILE);
    let tar = std::fs::read(&req.dest).unwrap();
    let names = tar_names(&tar);
    assert!(!names.contains(&".env".to_owned()), "{names:?}");
    assert!(names.contains(&"index.html".to_owned()));
    assert!(names.contains(&STATIC_DOCKERFILE.to_owned()));
    assert!(names.contains(&".dockerignore".to_owned()));
    let text = String::from_utf8_lossy(&tar);
    assert!(text.contains("caddy\", \"file-server\""));
    assert_eq!(
        lint::check(&static_site_dockerfile("docker.io/library/caddy:2-alpine")),
        Ok(())
    );
}

#[tokio::test]
async fn bad_or_missing_dockerfiles_stop_before_packing() {
    let src = repo();
    let work = tempfile::tempdir().unwrap();
    let f = fetcher(work.path());
    for (path, want) in [
        ("bad.Dockerfile", "URL"),
        ("Dockerfile", "not found"),
        ("linked/web.Dockerfile", "symbolic link"),
        ("passwd", "symbolic link"),
    ] {
        let req = request(work.path(), ContextKind::Dockerfile(path.into()));
        let err = f
            .clone_and_pack(&req, local_clone(src.path()))
            .await
            .unwrap_err();
        assert!(matches!(err, FetchError::Source(_)), "{path}: {err:?}");
        assert!(err.to_string().contains(want), "{path}: {err}");
        assert!(!err.is_transient());
        assert!(!req.dest.exists());
    }
}

#[tokio::test]
async fn a_missing_branch_is_a_git_error() {
    let src = repo();
    let work = tempfile::tempdir().unwrap();
    let f = fetcher(work.path());
    let req = request(work.path(), ContextKind::StaticSite);
    let source = src.path().to_owned();
    let err = f
        .clone_and_pack(&req, move |dest| {
            let mut args = local_clone(&source)(dest);
            let i = args.iter().position(|a| a == "main").unwrap();
            args[i] = "nope".into();
            args
        })
        .await
        .unwrap_err();
    assert!(matches!(err, FetchError::Git(_)), "{err:?}");
}

#[test]
fn clone_arguments_pin_the_address_and_lock_git_down() {
    let url = GitUrl::parse("https://git.example.com:8443/team/app.git").unwrap();
    let args: Vec<String> = clone_args(
        &url,
        "203.0.113.7".parse().unwrap(),
        "release/1.2",
        Path::new("/w/src"),
    )
    .into_iter()
    .map(|a| a.into_string().unwrap())
    .collect();
    let joined = args.join(" ");
    for part in [
        "-c protocol.allow=never",
        "-c protocol.https.allow=always",
        "-c http.followRedirects=false",
        "-c http.curloptResolve=git.example.com:8443:203.0.113.7",
        "-c credential.helper=",
        "--depth=1",
        "--no-recurse-submodules",
        "--branch release/1.2 -- https://git.example.com:8443/team/app.git /w/src",
    ] {
        assert!(joined.contains(part), "{part} missing from {joined}");
    }
    // Every option comes before `--`; the URL and destination after it.
    let dash = args.iter().position(|a| a == "--").unwrap();
    assert_eq!(args.len() - dash, 3);
    let v6 = clone_args(
        &url,
        "2001:db8::1".parse().unwrap(),
        "main",
        Path::new("/w/src"),
    );
    assert!(
        v6.iter()
            .any(|a| a == "http.curloptResolve=git.example.com:8443:[2001:db8::1]")
    );
}

#[test]
fn every_resolved_address_must_be_public() {
    let a = |s: &str| s.parse::<SocketAddr>().unwrap();
    assert_eq!(
        pick_address("h", &[a("8.8.8.8:443"), a("[2606:4700::1111]:443")]).unwrap(),
        "8.8.8.8".parse::<IpAddr>().unwrap()
    );
    for bad in [
        vec![a("8.8.8.8:443"), a("10.0.0.1:443")],
        vec![a("169.254.169.254:443")],
        vec![a("127.0.0.1:443")],
        vec![a("[::1]:443")],
        vec![a("[fd00::1]:443")],
    ] {
        assert!(
            matches!(pick_address("h", &bad), Err(FetchError::NotPublic { .. })),
            "{bad:?}"
        );
    }
    assert!(matches!(
        pick_address("h", &[]),
        Err(FetchError::Resolve { .. })
    ));
}

#[tokio::test]
async fn the_newest_commit_of_a_branch_is_read_without_a_clone() {
    let src = repo();
    // A name that git also lists when it is asked for `main`.
    git(src.path(), &["branch", "x/refs/heads/main"]);
    let work = tempfile::tempdir().unwrap();
    let f = fetcher(work.path());
    let url = GitUrl::parse("https://git.example.com/a/b.git").unwrap();
    let ask = |branch: &str| {
        let real = ls_remote_args(&url, "192.0.2.1".parse().unwrap(), branch);
        // The same call, but over the file transport.
        let mut args: Vec<OsString> = vec!["-c".into(), "protocol.file.allow=always".into()];
        let local = OsString::from(format!("file://{}", src.path().display()));
        args.extend(
            real.into_iter()
                .map(|a| if a == url.as_str() { local.clone() } else { a }),
        );
        args
    };
    let nowhere = Path::new("/nonexistent");
    let out = f.git(&ask("main"), nowhere, None).await.unwrap();
    assert_eq!(out.lines().count(), 2, "{out}");
    let first = parse_ls_remote(&out, "main").unwrap();

    std::fs::write(src.path().join("new"), "1").unwrap();
    git(src.path(), &["add", "-A"]);
    git(src.path(), &["commit", "-q", "-m", "next"]);
    let out = f.git(&ask("main"), nowhere, None).await.unwrap();
    let second = parse_ls_remote(&out, "main").unwrap();
    assert_ne!(first, second);
    assert!(!work.path().join("checkouts").exists());

    let out = f.git(&ask("gone"), nowhere, None).await.unwrap();
    let e = parse_ls_remote(&out, "gone").unwrap_err();
    assert!(!e.is_transient(), "{e}");
    assert!(parse_ls_remote("not-a-commit\trefs/heads/main\n", "main").is_err());
}

#[test]
fn asking_for_a_commit_is_pinned_like_a_clone() {
    let url = GitUrl::parse("https://git.example.com/a/b.git").unwrap();
    let args = ls_remote_args(&url, "192.0.2.1".parse().unwrap(), "main");
    let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
    for want in [
        "protocol.allow=never",
        "protocol.https.allow=always",
        "http.followRedirects=false",
        "http.curloptResolve=git.example.com:443:192.0.2.1",
    ] {
        assert!(args.contains(&want), "{want}");
    }
    assert_eq!(
        args[args.len() - 4..],
        ["ls-remote", "--", url.as_str(), "refs/heads/main"]
    );
}
