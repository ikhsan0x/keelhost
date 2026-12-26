#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::source::{
    ContextKind, FetchRequest, GitConfig, GitFetcher, Remote, clone_args, ls_remote_args,
    parse_ls_remote,
};

const TOKEN: &str = "github_pat_s3cretValue";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn url(raw: &str) -> GitUrl {
    GitUrl::parse(raw).unwrap()
}

fn token() -> RepoAccess {
    RepoAccess::parse(&url("https://github.com/a/b"), None, TOKEN).unwrap()
}

#[test]
fn entries_are_checked_and_never_repeated() {
    let u = url("https://gitlab.example.com/a/b");
    let long = "x".repeat(1025);
    for (name, token) in [
        (None, ""),
        (None, "short"),
        (None, "two words here"),
        (None, "line\nbreak-in-it"),
        (None, "ünicode-token"),
        (None, long.as_str()),
        (Some("a:b"), TOKEN),
        (Some("a b"), TOKEN),
        (Some("a\r\nX-Evil: 1"), TOKEN),
    ] {
        let e = RepoAccess::parse(&u, name, token).unwrap_err().to_string();
        assert!(!e.contains(TOKEN) && !e.contains("evil"), "{e}");
        assert!(token.is_empty() || !e.contains(token), "{e}");
    }
    let of = |raw: &str, name| {
        let a = RepoAccess::parse(&url(raw), name, &format!(" {TOKEN}\n")).unwrap();
        a.credentials.to_string()
    };
    assert_eq!(
        of("https://github.com/a/b", None),
        format!("x-access-token:{TOKEN}")
    );
    assert_eq!(
        of("https://bitbucket.org/a/b", Some(" ")),
        format!("x-token-auth:{TOKEN}")
    );
    assert_eq!(
        of("https://gitlab.com/a/b", Some("gitlab+deploy-token-1")),
        format!("gitlab+deploy-token-1:{TOKEN}")
    );
    assert!(!format!("{:?}", token()).contains("s3cret"));
}

#[test]
fn a_token_is_bound_to_its_app_and_host() {
    let store = Store::open_in_memory().unwrap();
    let key = MasterKey::generate().unwrap();
    let home = url("https://github.com/acme/site");
    save(&store, &key, "blog", &home, &token(), 5).unwrap();
    let open = |slug: &str, raw: &str| load(&store, &key, slug, &url(raw)).unwrap();
    let got = open("blog", "https://github.com/acme/other").unwrap();
    assert_eq!(*got.credentials, *token().credentials);
    for (slug, raw) in [
        ("blog", "https://github.com.evil.example/acme/site"),
        ("blog", "https://github.com:8443/acme/site"),
        ("shop", "https://github.com/acme/site"),
    ] {
        assert!(open(slug, raw).is_none(), "{slug} {raw}");
    }
    assert_eq!(saved_at(&store, "blog", &home).unwrap(), Some(5));

    // Even a row that is moved in the database does not open elsewhere.
    let sealed = store.secret("git:blog", "github.com:443").unwrap().unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains(TOKEN));
    store
        .put_secret("git:blog", "evil.example:443", &sealed, 6)
        .unwrap();
    let moved = load(&store, &key, "blog", &url("https://evil.example/a"));
    assert!(matches!(moved, Err(AccessError::Secret(_))));
}

#[test]
fn only_the_token_of_the_current_host_is_kept() {
    let store = Store::open_in_memory().unwrap();
    let key = MasterKey::generate().unwrap();
    let (old, new) = (url("https://github.com/a/b"), url("https://gitlab.com/a/b"));
    save(&store, &key, "blog", &old, &token(), 1).unwrap();
    assert!(!keep_only(&store, "blog", Some(&old)).unwrap());
    save(&store, &key, "blog", &new, &token(), 2).unwrap();
    assert_eq!(saved_at(&store, "blog", &old).unwrap(), None);
    assert!(keep_only(&store, "blog", None).unwrap());
    assert!(store.secret_names("git:blog").unwrap().is_empty());
}

/// How the test host answers a request with the right token.
#[derive(Clone, Copy)]
enum Answer {
    Commit,
    Status(&'static str),
    /// Fails and puts the request's `Authorization` in the answer.
    Echo,
}

/// A Git host that speaks just enough of the "dumb" HTTP protocol for
/// `ls-remote`, asks for Basic credentials, and records them.
async fn host(answer: Answer) -> (u16, Arc<Mutex<Vec<Option<String>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let want = format!("Basic {}", *token().encoded());
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let mut buf = Vec::new();
            while !buf.ends_with(b"\r\n\r\n") {
                match c.read_u8().await {
                    Ok(b) => buf.push(b),
                    Err(_) => break,
                }
            }
            let head = String::from_utf8_lossy(&buf).into_owned();
            let auth = head
                .lines()
                .filter_map(|l| l.split_once(": "))
                .find(|(n, _)| n.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.to_owned());
            log.lock().unwrap().push(auth.clone());
            let (status, body) = match (auth, answer) {
                (Some(a), Answer::Commit) if a == want => {
                    ("200 OK", format!("{COMMIT}\trefs/heads/main\n"))
                }
                (Some(a), Answer::Status(s)) if a == want => (s, String::new()),
                (Some(a), Answer::Echo) if a == want => (
                    "500 Internal Server Error",
                    format!("cannot use {a} or {TOKEN}\n"),
                ),
                _ => ("401 Unauthorized", String::new()),
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nWWW-Authenticate: Basic realm=\"git\"\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = c.write_all(reply.as_bytes()).await;
            let _ = c.shutdown().await;
        }
    });
    (port, seen)
}

/// Runs the panel's own `ls-remote` call against the test host. The only
/// changes are plain HTTP to a loopback port instead of HTTPS; the token's
/// variables are made for the same address.
async fn ask(port: u16, access: Option<&RepoAccess>) -> Result<String, FetchError> {
    let real = url("https://git.example.com/a/b.git");
    let local = format!("http://127.0.0.1:{port}/a/b.git");
    let mut args: Vec<OsString> = vec!["-c".into(), "protocol.http.allow=always".into()];
    args.extend(
        ls_remote_args(&real, "192.0.2.1".parse().unwrap(), "main")
            .into_iter()
            .map(|a| {
                if a == real.as_str() {
                    local.clone().into()
                } else {
                    a
                }
            }),
    );
    let fetcher = GitFetcher::new(GitConfig {
        git: PathBuf::from("git"),
        ..GitConfig::default()
    });
    let remote = Remote {
        host: real.host(),
        url: &local,
        access,
    };
    let out = fetcher
        .git(&args, Path::new("/nonexistent"), Some(remote))
        .await?;
    parse_ls_remote(&out, "main")
}

#[tokio::test]
async fn git_sends_the_token_and_only_when_there_is_one() {
    let (port, seen) = host(Answer::Commit).await;
    let access = token();
    assert_eq!(ask(port, Some(&access)).await.unwrap(), COMMIT);
    let header = format!("Basic {}", *access.encoded());
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|a| a.as_ref() == Some(&header)),
        "the first request already carries it"
    );
    let e = ask(port, None).await.unwrap_err();
    let FetchError::Access { with_token, .. } = e else {
        panic!("{e:?}")
    };
    assert!(!with_token);
    assert_eq!(seen.lock().unwrap().last().unwrap(), &None);
}

#[tokio::test]
async fn a_refused_token_is_told_apart_from_other_trouble() {
    let wrong = RepoAccess::parse(&url("https://git.example.com/a"), None, "wrong-token").unwrap();
    let (port, _) = host(Answer::Commit).await;
    let e = ask(port, Some(&wrong)).await.unwrap_err();
    assert!(
        e.to_string().contains("did not accept the access token"),
        "{e}"
    );
    assert!(e.to_string().contains("git.example.com"), "{e}");
    for (status, refused) in [
        ("403 Forbidden", true),
        ("404 Not Found", true),
        ("429 Too Many Requests", false),
        ("503 Service Unavailable", false),
    ] {
        let (port, _) = host(Answer::Status(status)).await;
        let e = ask(port, Some(&token())).await.unwrap_err();
        let access = matches!(
            &e,
            FetchError::Access {
                with_token: true,
                ..
            }
        );
        assert_eq!(access, refused, "{status}: {e:?}");
        // A refusal does not go away by itself; an outage does.
        assert_eq!(e.is_transient(), !refused, "{status}");
    }
}

#[tokio::test]
async fn a_host_that_echoes_the_token_does_not_leak_it() {
    let (port, _) = host(Answer::Echo).await;
    let e = ask(port, Some(&token())).await.unwrap_err();
    let text = format!("{e} {e:?}");
    assert!(text.contains("[token]"), "the host's text is shown: {text}");
    assert!(!text.contains(TOKEN), "{text}");
    assert!(!text.contains(token().encoded().as_str()), "{text}");
}

#[test]
fn the_token_goes_to_the_exact_repository_and_not_on_the_command_line() {
    let u = url("https://git.example.com:8443/a/b.git");
    let vars = token().env(u.as_str());
    assert_eq!(
        vars[1].1.as_str(),
        "http.https://git.example.com:8443/a/b.git.extraHeader"
    );
    let ip = "192.0.2.1".parse().unwrap();
    let clone = clone_args(&u, ip, "main", Path::new("/w"));
    for arg in ls_remote_args(&u, ip, "main").iter().chain(&clone) {
        let arg = arg.to_str().unwrap();
        assert!(!arg.to_ascii_lowercase().contains("extraheader"), "{arg}");
    }
}

#[tokio::test]
async fn a_redirect_is_named_and_not_followed_with_the_token() {
    let (port, seen) = host(Answer::Status("301 Moved Permanently")).await;
    let e = ask(port, Some(&token())).await.unwrap_err();
    assert!(matches!(e, FetchError::Redirect { .. }), "{e:?}");
    assert!(!e.is_transient());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// The whole path over HTTPS against a private repository of your own:
///
/// ```text
/// KEELHOST_TEST_GIT_URL=https://github.com/you/private.git \
/// KEELHOST_TEST_GIT_TOKEN=... \
/// cargo test -p kh-deploy a_real_private_repository -- --ignored
/// ```
///
/// `KEELHOST_TEST_GIT_CA` names a CA file and means that the host is a
/// test server on this machine.
#[tokio::test]
#[ignore = "needs a private repository and its token"]
async fn a_real_private_repository() {
    let var = |name: &str| std::env::var(format!("KEELHOST_TEST_GIT_{name}")).ok();
    let u = url(&var("URL").unwrap());
    let branch = var("BRANCH").unwrap_or_else(|| "main".into());
    let good = RepoAccess::parse(&u, var("USERNAME").as_deref(), &var("TOKEN").unwrap()).unwrap();
    let wrong = RepoAccess::parse(&u, None, "not-the-real-token").unwrap();
    let work = tempfile::tempdir().unwrap();
    let fetcher = GitFetcher::new(GitConfig {
        work_dir: work.path().join("checkouts"),
        ..GitConfig::default()
    });
    let request = |access: Option<&RepoAccess>| FetchRequest {
        url: u.clone(),
        branch: branch.clone(),
        access: access.cloned(),
        kind: ContextKind::StaticSite,
        dest: work.path().join("builds/1.tar"),
    };
    let ca = var("CA");
    for access in [Some(&good), Some(&wrong), None] {
        let req = request(access);
        let (commit, fetched) = match &ca {
            None => (
                fetcher.latest_commit(&u, &branch, access).await,
                fetcher.fetch(req).await,
            ),
            Some(ca) => {
                let ca: [OsString; 2] = ["-c".into(), format!("http.sslCAInfo={ca}").into()];
                let ip = "127.0.0.1".parse().unwrap();
                let ask = [&ca[..], &ls_remote_args(&u, ip, &branch)].concat();
                let remote = Remote::new(&u, access);
                let out = fetcher.git(&ask, work.path(), Some(remote)).await;
                let clone = |dest: &Path| [&ca[..], &clone_args(&u, ip, &branch, dest)].concat();
                (
                    out.and_then(|out| parse_ls_remote(&out, &branch)),
                    fetcher.clone_and_pack(&req, clone).await,
                )
            }
        };
        if access == Some(&good) {
            assert_eq!(commit.unwrap(), fetched.unwrap().commit);
            continue;
        }
        for e in [commit.unwrap_err(), fetched.unwrap_err()] {
            assert!(matches!(e, FetchError::Access { .. }), "{e:?}");
        }
    }
}
