//! Validation for Git-based app sources.
//!
//! The panel clones these repositories itself, so every value here ends up
//! on a `git` command line. The rules are stricter than Git's own on
//! purpose: only `https://` URLs on public DNS names, no credentials, no
//! option-looking values and no path that could leave the repository.

use serde::{Deserialize, Serialize};

use crate::CoreError;

/// What the owner decides about an app whose build is worked out from its
/// repository (ADR-0032). What is empty is up to the repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildHints {
    /// The app's folder in the repository; empty for the top one.
    #[serde(default)]
    pub folder: String,
    /// Replaces the build step: a program and its arguments.
    #[serde(default)]
    pub build_command: Vec<String>,
    /// Replaces the command that starts the app.
    #[serde(default)]
    pub start_command: Vec<String>,
    /// The port the app listens on, for one that ignores `PORT`.
    #[serde(default)]
    pub port: Option<u16>,
}

impl BuildHints {
    pub fn validate(&self) -> Result<(), CoreError> {
        if !self.folder.is_empty() {
            check_repo_path(&self.folder)?;
        }
        for command in [&self.build_command, &self.start_command] {
            if !command.is_empty() {
                check_command(command)?;
            }
        }
        if self.port == Some(0) {
            return Err(CoreError::InvalidSource("a port is 1 to 65535".into()));
        }
        Ok(())
    }
}

/// A program and its arguments. Nothing splits, expands or quotes them on
/// the way to the process, so there is no shell unless the owner names one.
pub fn check_command(args: &[String]) -> Result<(), CoreError> {
    const MAX_ARGS: usize = 32;
    const MAX_BYTES: usize = 4096;
    let err = |why: &str| Err(CoreError::InvalidSource(why.into()));
    if args.first().is_none_or(|program| {
        program.is_empty() || program.starts_with('-') || program.contains(char::is_whitespace)
    }) {
        return err("a command starts with a program name, without spaces or a leading dash");
    }
    if args.len() > MAX_ARGS || args.iter().map(String::len).sum::<usize>() > MAX_BYTES {
        return err("a command has at most 32 arguments and 4096 bytes");
    }
    if args.iter().any(|a| a.contains(char::is_control)) {
        return err("a command cannot contain control characters");
    }
    Ok(())
}

/// A repository URL the panel may clone: `https://host[:port]/path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitUrl {
    raw: String,
    host: String,
    port: u16,
}

impl GitUrl {
    pub const MAX_LEN: usize = 400;

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        // The message repeats the URL, but never one that may hold a token.
        let err = || {
            CoreError::InvalidSource(if raw.contains('@') {
                "a Git URL may not contain a user name or token; the access token of a \
                 private repository has its own field"
                    .into()
            } else {
                format!("invalid Git URL {raw:?}")
            })
        };
        if raw.len() > Self::MAX_LEN || !raw.is_ascii() {
            return Err(err());
        }
        let rest = raw.strip_prefix("https://").ok_or_else(|| {
            CoreError::InvalidSource("only https:// Git URLs are supported".into())
        })?;
        let (authority, path) = rest.split_once('/').ok_or_else(err)?;
        if authority.contains('@') {
            return Err(err());
        }
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) => {
                let port: u16 = p
                    .parse()
                    .ok()
                    .filter(|n| *n > 0 && p.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(err)?;
                (h, port)
            }
            None => (authority, 443),
        };
        if !valid_public_host(host) {
            return Err(err());
        }
        let path_ok = !path.is_empty()
            && !path.contains("..")
            && !path.contains("//")
            && path.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'~')
            });
        if !path_ok {
            return Err(err());
        }
        Ok(Self {
            raw: raw.to_owned(),
            host: host.to_owned(),
            port,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// The DNS name to resolve (lowercase, never an IP literal).
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

/// Lowercase public DNS name with at least two labels. IP literals,
/// `localhost` and `.internal`/`.local` names are refused; the resolved
/// addresses are checked separately with [`crate::net::is_public`].
pub(crate) fn valid_public_host(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    if host.is_empty() || host.len() > 253 || labels.len() < 2 {
        return false;
    }
    let labels_ok = labels.iter().all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    let numeric_tld = labels
        .last()
        .is_some_and(|t| t.bytes().all(|b| b.is_ascii_digit()));
    let reserved = ["localhost", "internal", "local", "invalid", "test"]
        .iter()
        .any(|r| host == *r || host.ends_with(&format!(".{r}")));
    labels_ok && !numeric_tld && !reserved
}

/// A branch name: Git's ref rules, minus anything that could read as an
/// option or a revision expression.
pub fn check_branch(raw: &str) -> Result<(), CoreError> {
    let ok = !raw.is_empty()
        && raw.len() <= 200
        && !raw.starts_with(['-', '/', '.'])
        && !raw.ends_with(['/', '.'])
        && !raw.ends_with(".lock")
        && !raw.contains("..")
        && !raw.contains("//")
        && !raw.contains("/.")
        && !raw.contains("@{")
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(CoreError::InvalidSource(format!(
            "invalid branch name {raw:?}"
        )))
    }
}

/// A file path inside the repository, such as `Dockerfile` or
/// `docker/web.Dockerfile`. Relative, no `.`/`..` components.
pub fn check_repo_path(raw: &str) -> Result<(), CoreError> {
    let ok = !raw.is_empty()
        && raw.len() <= 200
        && raw.split('/').all(|c| {
            !c.is_empty()
                && c != "."
                && c != ".."
                && !c.starts_with('-')
                && c.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        });
    if ok {
        Ok(())
    } else {
        Err(CoreError::InvalidSource(format!(
            "invalid path in repository {raw:?}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_urls() {
        for ok in [
            "https://github.com/acme/site",
            "https://github.com/acme/site.git",
            "https://gitlab.example.com:8443/group/sub/repo.git",
            "https://codeberg.org/a_b/c-d~x",
        ] {
            assert!(GitUrl::parse(ok).is_ok(), "{ok}");
        }
        let u = GitUrl::parse("https://gitlab.example.com:8443/g/r").unwrap();
        assert_eq!((u.host(), u.port()), ("gitlab.example.com", 8443));
        assert_eq!(GitUrl::parse("https://github.com/a/b").unwrap().port(), 443);
        for bad in [
            "",
            "http://github.com/a/b",
            "git://github.com/a/b",
            "ssh://git@github.com/a/b",
            "git@github.com:a/b.git",
            "file:///etc",
            "ext::sh -c id",
            "https://user:token@github.com/a/b",
            "https://github.com",
            "https://github.com/",
            "https://127.0.0.1/a/b",
            "https://169.254.169.254/latest",
            "https://[::1]/a",
            "https://localhost/a",
            "https://git.local/a",
            "https://metadata.google.internal/a",
            "https://GitHub.com/a/b",
            "https://github.com:0/a",
            "https://github.com:99999/a",
            "https://github.com/a/../b",
            "https://github.com/a//b",
            "https://github.com/a/b?x=1",
            "https://github.com/a/b#frag",
            "https://github.com/a b",
            "https://github.com/a/b\n",
            "https://github.com/ä",
        ] {
            assert!(GitUrl::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_token_in_a_url_is_not_repeated() {
        let long = format!("https://u:s3cret@github.com/{}", "a".repeat(400));
        for bad in [
            "https://s3cret@github.com/a/b",
            "https://u:s3cret@github.com/a/b",
            "https://u:x/s3cret@github.com/a/b",
            "https://u:s3cret@github.com/ä",
            "http://u:s3cret@github.com/a/b",
            long.as_str(),
        ] {
            let e = GitUrl::parse(bad).unwrap_err().to_string();
            assert!(!e.contains("s3cret"), "{e}");
        }
    }

    #[test]
    fn branches() {
        for ok in ["main", "release/1.2", "feat_x-y", "v1.0"] {
            assert!(check_branch(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-b",
            "--upload-pack=x",
            "/main",
            "main/",
            ".hidden",
            "a..b",
            "a//b",
            "a/.b",
            "x.lock",
            "HEAD@{1}",
            "a b",
            "a~1",
            "a^",
            "a:b",
        ] {
            assert!(check_branch(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hints() {
        let cmd = |args: &[&str]| args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        assert!(BuildHints::default().validate().is_ok());
        let good = BuildHints {
            folder: "apps/web".into(),
            build_command: cmd(&["npm", "run", "build:web"]),
            start_command: cmd(&["sh", "-c", "exec node server.js --port \"$PORT\""]),
            port: Some(4000),
        };
        assert!(good.validate().is_ok());
        let long = "x".repeat(5000);
        for bad in [
            &[""][..],
            &["-c", "id"],
            &["npm run build"],
            &["npm", "run\nRUN id"],
            &["npm", &long],
            &["a"; 33],
        ] {
            let build = BuildHints {
                build_command: cmd(bad),
                ..BuildHints::default()
            };
            let start = BuildHints {
                start_command: cmd(bad),
                ..BuildHints::default()
            };
            assert!(
                build.validate().is_err() && start.validate().is_err(),
                "{bad:?}"
            );
        }
        for folder in ["/", "..", "a/../b", "a b", "a/", "$HOME", "a\nRUN id"] {
            let bad = BuildHints {
                folder: folder.into(),
                ..BuildHints::default()
            };
            assert!(bad.validate().is_err(), "{folder}");
        }
        let zero = BuildHints {
            port: Some(0),
            ..BuildHints::default()
        };
        assert!(zero.validate().is_err());
    }

    #[test]
    fn repo_paths() {
        for ok in ["Dockerfile", "docker/web.Dockerfile", ".docker/Dockerfile"] {
            assert!(check_repo_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "/Dockerfile",
            "../Dockerfile",
            "a/../../b",
            "./Dockerfile",
            "a//b",
            "a/",
            "-f",
            "a b",
            "a\\b",
        ] {
            assert!(check_repo_path(bad).is_err(), "{bad}");
        }
    }
}
