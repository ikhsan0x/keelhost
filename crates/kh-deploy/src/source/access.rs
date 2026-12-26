//! Access tokens for private repositories (ADR-0020).
//!
//! A token is sealed for one app *and* the host it was given for, so an app
//! that is pointed at another host never sends it there. Git gets it as one
//! configuration value in its environment: not on the command line, not in
//! a file and not in the checkout's own configuration.

use std::future::Future;
use std::pin::Pin;

use data_encoding::BASE64;
use kh_core::source::GitUrl;
use kh_secrets::{MasterKey, SecretError};
use kh_store::{Store, StoreError};
use thiserror::Error;
use zeroize::Zeroizing;

use super::{FetchError, Fetcher};

/// What a user name and a token for one repository host come to.
#[derive(Clone, PartialEq, Eq)]
pub struct RepoAccess {
    /// `username:token`, as HTTP Basic takes it.
    credentials: Zeroizing<String>,
}

impl std::fmt::Debug for RepoAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RepoAccess(..)")
    }
}

#[derive(Debug, Error)]
pub enum AccessError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("the saved access token could not be opened: {0}")]
    Secret(#[from] SecretError),
    /// Never says what was entered.
    #[error("{0}")]
    Invalid(&'static str),
}

/// Most hosts want some user name next to a token and do not look at it.
fn default_username(host: &str) -> &'static str {
    match host {
        "bitbucket.org" => "x-token-auth",
        _ => "x-access-token",
    }
}

fn plain(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_graphic())
}

impl RepoAccess {
    const TOKEN_LEN: std::ops::RangeInclusive<usize> = 8..=1024;
    const MAX_USERNAME: usize = 255;

    /// Checks what the owner entered for the host of `url`.
    pub fn parse(url: &GitUrl, username: Option<&str>, token: &str) -> Result<Self, AccessError> {
        let username = match username.map(str::trim) {
            None | Some("") => default_username(url.host()),
            Some(name) => name,
        };
        if username.len() > Self::MAX_USERNAME || username.contains(':') || !plain(username) {
            return Err(AccessError::Invalid(
                "the user name for the token is not valid",
            ));
        }
        let token = token.trim();
        if !Self::TOKEN_LEN.contains(&token.len()) || !plain(token) {
            return Err(AccessError::Invalid(
                "that does not look like an access token",
            ));
        }
        Ok(Self {
            credentials: Zeroizing::new(format!("{username}:{token}")),
        })
    }

    fn encoded(&self) -> Zeroizing<String> {
        Zeroizing::new(BASE64.encode(self.credentials.as_bytes()))
    }

    /// Environment variables that make Git send the token to `url` and
    /// to nothing else.
    pub(super) fn env(&self, url: &str) -> [(&'static str, Zeroizing<String>); 3] {
        let key = format!("http.{url}.extraHeader");
        let header = format!("Authorization: Basic {}", *self.encoded());
        [
            ("GIT_CONFIG_COUNT", Zeroizing::new("1".into())),
            ("GIT_CONFIG_KEY_0", Zeroizing::new(key)),
            ("GIT_CONFIG_VALUE_0", Zeroizing::new(header)),
        ]
    }

    /// Takes the token out of text from Git. Git does not print it, but a
    /// server can put what it was sent into its answer, which Git shows.
    pub(super) fn redact(&self, text: &str) -> String {
        let token = self.credentials.split_once(':').map_or("", |(_, t)| t);
        text.replace(self.encoded().as_str(), "[token]")
            .replace(token, "[token]")
    }
}

/// Scope under which an app's repository token is sealed.
pub fn git_scope(slug: &str) -> String {
    format!("git:{slug}")
}

/// The name a token is sealed under: the host and port it may be sent to.
fn secret_name(url: &GitUrl) -> String {
    format!("{}:{}", url.host(), url.port())
}

/// Seals the token for the app and the host of `url`, in place of any other.
pub fn save(
    store: &Store,
    key: &MasterKey,
    slug: &str,
    url: &GitUrl,
    access: &RepoAccess,
    now: i64,
) -> Result<(), AccessError> {
    let (scope, name) = (git_scope(slug), secret_name(url));
    let sealed = key.seal(&scope, &name, access.credentials.as_bytes())?;
    store.put_secret(&scope, &name, &sealed, now)?;
    keep_only(store, slug, Some(url))?;
    Ok(())
}

/// The app's token for the host of `url`, if there is one.
pub fn load(
    store: &Store,
    key: &MasterKey,
    slug: &str,
    url: &GitUrl,
) -> Result<Option<RepoAccess>, AccessError> {
    let (scope, name) = (git_scope(slug), secret_name(url));
    let Some(sealed) = store.secret(&scope, &name)? else {
        return Ok(None);
    };
    let plain = key.open(&scope, &name, &sealed)?;
    let text = std::str::from_utf8(&plain).map_err(|_| SecretError::Malformed)?;
    Ok(Some(RepoAccess {
        credentials: Zeroizing::new(text.to_owned()),
    }))
}

/// When the app's token for the host of `url` was saved.
pub fn saved_at(store: &Store, slug: &str, url: &GitUrl) -> Result<Option<i64>, StoreError> {
    let name = secret_name(url);
    let names = store.secret_names(&git_scope(slug))?;
    Ok(names.into_iter().find(|(n, _)| *n == name).map(|(_, t)| t))
}

/// Deletes the app's tokens except the one for the host of `url`. Returns
/// whether there were any.
pub fn keep_only(store: &Store, slug: &str, url: Option<&GitUrl>) -> Result<bool, StoreError> {
    let scope = git_scope(slug);
    let keep = url.map(secret_name);
    let mut deleted = false;
    for (name, _) in store.secret_names(&scope)? {
        if Some(&name) != keep.as_ref() {
            deleted |= store.delete_secret(&scope, &name)?;
        }
    }
    Ok(deleted)
}

type Checked<'a> = Pin<Box<dyn Future<Output = Result<(), FetchError>> + Send + 'a>>;

/// Lets the API try a token before it is saved, without a whole [`Fetcher`].
pub trait RepoCheck: Send + Sync {
    /// Whether the host lets `access` read the branch.
    fn check<'a>(&'a self, url: &'a GitUrl, branch: &'a str, access: &'a RepoAccess)
    -> Checked<'a>;
}

impl<F: Fetcher> RepoCheck for F {
    fn check<'a>(
        &'a self,
        url: &'a GitUrl,
        branch: &'a str,
        access: &'a RepoAccess,
    ) -> Checked<'a> {
        Box::pin(async move {
            self.latest_commit(url, branch, Some(access))
                .await
                .map(|_| ())
        })
    }
}

#[cfg(test)]
#[path = "access/tests.rs"]
mod tests;
