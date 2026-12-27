//! Removes secrets from text before it goes to the LLM provider.
//!
//! Two layers. [`Scrubber`] replaces the exact values the panel knows to be
//! secret (every app's environment, tokens, keys), wherever they appear.
//! [`patterns`] recognises what a secret looks like, for the ones the panel
//! does not know, and also takes out e-mail and IP addresses of visitors.
//! Patterns can miss a short or unusual secret; that is why app logs only
//! leave the server when the owner turned it on.

use std::net::IpAddr;

use serde_json::Value;
use zeroize::Zeroizing;

const GONE: &str = "[secret]";
/// Shorter values ("1", "true", "info") would blank out ordinary text.
const MIN_KNOWN: usize = 6;

/// Knows the secrets of this server. Debug output shows only how many.
pub struct Scrubber {
    /// Longest first, so a value that contains another goes as a whole.
    known: Vec<Zeroizing<String>>,
}

impl std::fmt::Debug for Scrubber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Scrubber({} values)", self.known.len())
    }
}

impl Scrubber {
    /// Multi-line values also count line by line.
    pub fn new(values: impl IntoIterator<Item = Zeroizing<String>>) -> Self {
        let mut known: Vec<Zeroizing<String>> = Vec::new();
        for v in values {
            for line in v.lines().map(str::trim).filter(|l| l.len() >= MIN_KNOWN) {
                known.push(Zeroizing::new(line.to_owned()));
            }
        }
        known.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        known.dedup();
        Self { known }
    }

    fn known_only(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for secret in &self.known {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), GONE);
            }
        }
        out
    }

    /// Both layers, for text that comes from outside the panel.
    pub fn text(&self, text: &str) -> String {
        patterns(&self.known_only(text))
    }

    /// Both layers on every string in `value`.
    pub fn value(&self, value: &mut Value) {
        walk(value, &|s| self.text(s));
    }

    /// The last check on a whole request: known values only, because
    /// patterns would damage the ids the provider needs back.
    pub(crate) fn payload(&self, value: &mut Value) {
        walk(value, &|s| self.known_only(s));
    }
}

fn walk(value: &mut Value, f: &impl Fn(&str) -> String) {
    match value {
        Value::String(s) => *s = f(s),
        Value::Array(items) => items.iter_mut().for_each(|v| walk(v, f)),
        Value::Object(map) => map.values_mut().for_each(|v| walk(v, f)),
        _ => {}
    }
}

/// Names that announce a secret in `NAME=value` or `name: value`.
const SECRET_NAMES: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "access_key",
    "accesskey",
    "access-key",
    "private_key",
    "authorization",
    "credential",
    "cookie",
    "session",
    "signature",
    "auth",
];

/// How the tokens of well-known services begin.
const PREFIXES: &[&str] = &[
    "keelhost_",
    "sk-",
    "sk_",
    "pk_",
    "rk_",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xapp-",
    "AKIA",
    "ASIA",
    "AIza",
    "eyJ",
    "npm_",
    "dop_v1_",
    "hf_",
    "gsk_",
    "whsec_",
    "SG.",
    "shpat_",
];

/// Replaces what looks like a secret, an e-mail address or an IP address.
pub fn patterns(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_key = false;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
            in_key = !line.contains("-----END");
            out.push_str(GONE);
        } else if in_key {
            in_key = !line.contains("-----END");
        } else {
            redact_line(line, &mut out);
        }
    }
    out
}

fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '{' | '}' | '<' | '>' | '|'
        )
}

/// Splits a line into words and what stands between them. A secret name
/// followed by `=` or `:` takes the next word with it.
fn redact_line(line: &str, out: &mut String) {
    let mut rest = line;
    let mut secret_next = false;
    while !rest.is_empty() {
        let gap = rest.find(|c| !is_separator(c)).unwrap_or(rest.len());
        out.push_str(&rest[..gap]);
        rest = &rest[gap..];
        let end = rest.find(is_separator).unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        rest = tail;
        if word.is_empty() {
            continue;
        }
        if matches!(word, "=" | ":" | "=>") {
            out.push_str(word);
            continue;
        }
        if secret_next {
            // `Authorization: Bearer x`: the scheme is not the secret.
            if ["bearer", "basic", "token", "digest"].contains(&word.to_ascii_lowercase().as_str())
            {
                out.push_str(word);
            } else {
                out.push_str(GONE);
                secret_next = false;
            }
            continue;
        }
        secret_next = word_into(word, out);
        // `password` alone is a word; `"password":` or `password =` names
        // the value that follows.
        if !secret_next && names_secret(word) {
            let next = rest.trim_start_matches(is_separator);
            secret_next = next.starts_with('=') || next.starts_with(':');
        }
        if ["bearer", "basic"].contains(&word.to_ascii_lowercase().as_str()) {
            secret_next = true;
        }
    }
}

fn names_secret(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    SECRET_NAMES.iter().any(|n| lower.contains(n))
}

/// Writes one word, cleaned. True when it ends in a secret's name and a
/// separator, so that the next word is the secret.
fn word_into(word: &str, out: &mut String) -> bool {
    if let Some(at) = word.find("://") {
        url_into(word, at, out);
        return false;
    }
    if word.starts_with('/') {
        out.push_str(&plain(word));
        return false;
    }
    if let Some(at) = word.find(['=', ':']) {
        let (name, value) = (&word[..at], &word[at + 1..]);
        if names_secret(name) {
            out.push_str(&word[..=at]);
            if value.is_empty() {
                return true;
            }
            out.push_str(GONE);
            return false;
        }
        if word.as_bytes()[at] == b'=' {
            out.push_str(&word[..=at]);
            return word_into(value, out);
        }
    }
    out.push_str(&plain(word));
    false
}

/// Drops the user info and the query of a URL, and checks its path.
fn url_into(word: &str, scheme_end: usize, out: &mut String) {
    let (scheme, rest) = word.split_at(scheme_end + 3);
    out.push_str(scheme);
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(host_end);
    let host = match authority.rsplit_once('@') {
        Some((_, host)) => {
            out.push_str("[secret]@");
            host
        }
        None => authority,
    };
    out.push_str(host);
    let path_end = tail.find(['?', '#']).unwrap_or(tail.len());
    path_into(&tail[..path_end], out);
    if path_end < tail.len() {
        out.push_str("?[query]");
    }
}

fn path_into(path: &str, out: &mut String) {
    for (i, part) in path.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        out.push_str(if looks_random(part) || has_prefix(part) {
            GONE
        } else {
            part
        });
    }
}

/// A word with no name in front of it.
fn plain(word: &str) -> String {
    let core = word.trim_matches(|c: char| matches!(c, '[' | ']' | '.' | '!' | '?'));
    if is_ip(core) {
        return word.replace(core, "[ip]");
    }
    if is_email(core) {
        return word.replace(core, "[email]");
    }
    if core.starts_with('/') {
        let mut out = String::new();
        let end = word.find('?').unwrap_or(word.len());
        path_into(&word[..end], &mut out);
        if end < word.len() {
            out.push_str("?[query]");
        }
        return out;
    }
    if has_prefix(core) || looks_random(core) {
        return GONE.to_owned();
    }
    word.to_owned()
}

fn has_prefix(word: &str) -> bool {
    word.len() >= 16 && PREFIXES.iter().any(|p| word.starts_with(p))
}

fn is_ip(word: &str) -> bool {
    let host = word.rsplit_once("]:").map_or(word, |(h, _)| h);
    if host.parse::<IpAddr>().is_ok() {
        // `::` and `0.0.0.0` are where an app listens, not who visits.
        return !matches!(host, "::" | "0.0.0.0" | "127.0.0.1" | "::1");
    }
    host.rsplit_once(':')
        .is_some_and(|(h, port)| port.parse::<u16>().is_ok() && h.contains('.') && is_ip(h))
}

fn is_email(word: &str) -> bool {
    word.split_once('@').is_some_and(|(user, host)| {
        !user.is_empty() && host.contains('.') && !host.contains(['/', '@'])
    })
}

/// Long words that mix letters and digits as a generated key does. Also
/// catches commit ids and digests, which the model does not need.
fn looks_random(word: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '_' | '-' | '=' | '.');
    if word.len() < 20 || !word.chars().all(ok) {
        return false;
    }
    let digits = word.chars().filter(char::is_ascii_digit).count();
    let letters = word.chars().filter(char::is_ascii_alphabetic).count();
    // Names like `node_modules-2024.build` have few digits and separators.
    let separators = word.len() - digits - letters;
    digits * 10 >= word.len() && letters > 0 && separators * 6 <= word.len() && entropy(word) > 3.0
}

/// Shannon entropy in bits per character.
fn entropy(word: &str) -> f64 {
    let mut counts = [0u32; 128];
    for b in word.bytes().filter(u8::is_ascii) {
        counts[usize::from(b)] += 1;
    }
    let n = word.len() as f64;
    counts
        .iter()
        .filter(|c| **c > 0)
        .map(|c| f64::from(*c) / n)
        .map(|p| -p * p.log2())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scrubber(values: &[&str]) -> Scrubber {
        Scrubber::new(values.iter().map(|v| Zeroizing::new((*v).to_owned())))
    }

    #[test]
    fn known_values_go_wherever_they_are() {
        let s = scrubber(&["hunter2-hunter2", "short", "line one of it\nline two of it"]);
        assert_eq!(s.text("pw is hunter2-hunter2!"), "pw is [secret]!");
        assert_eq!(s.text("a short word"), "a short word");
        assert_eq!(s.text("x line two of it y"), "x [secret] y");
        let mut v = json!({"a": ["hunter2-hunter2"], "n": 3});
        s.payload(&mut v);
        assert_eq!(v, json!({"a": ["[secret]"], "n": 3}));
        assert!(!format!("{s:?}").contains("hunter2"));
    }

    #[test]
    fn a_value_inside_another_leaves_no_rest() {
        let s = scrubber(&["abcdef", "abcdef-and-more"]);
        assert_eq!(s.text("k abcdef-and-more"), "k [secret]");
    }

    #[test]
    fn secrets_by_their_looks() {
        for (dirty, clean) in [
            ("DB_PASSWORD=pg123 ok", "DB_PASSWORD=[secret] ok"),
            ("password: letmein", "password: [secret]"),
            (
                r#"{"apiKey": "abc", "n": 1}"#,
                r#"{"apiKey": "[secret]", "n": 1}"#,
            ),
            (r#"{"token":"abc"}"#, r#"{"token":"[secret]"}"#),
            ("secret = abc", "secret = [secret]"),
            (
                "Authorization: Bearer abc.def",
                "Authorization: Bearer [secret]",
            ),
            ("sent Bearer abc", "sent Bearer [secret]"),
            (
                "postgres://app:pw@db:5432/x",
                "postgres://[secret]@db:5432/x",
            ),
            (
                "GET https://x.io/a?token=1&b=2 200",
                "GET https://x.io/a?[query] 200",
            ),
            ("GET /reset?code=99 200", "GET /reset?[query] 200"),
            ("key sk-abcdefghijklmnopqrst", "key [secret]"),
            ("got ghp_abcdefghijklmnopqrstuv.", "got [secret]"),
            ("got keelhost_abcdefghijklmnopqrstuv.", "got [secret]"),
            ("id 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b", "id [secret]"),
            ("/reset/9f86d081884c7d659a2feaa0c55ad015", "/reset/[secret]"),
            ("mail to jo@example.com failed", "mail to [email] failed"),
            (
                "from 198.51.100.7 and 198.51.100.7:4431",
                "from [ip] and [ip]",
            ),
            ("from 2001:db8::7", "from [ip]"),
        ] {
            assert_eq!(patterns(dirty), clean, "{dirty}");
        }
    }

    #[test]
    fn ordinary_text_stays() {
        for s in [
            "Server listening on http://0.0.0.0:3000/",
            "the app did not answer on its port: connect: connection refused",
            "Error: Cannot find module './config/database.production.js'",
            "npm run build exited with status 1",
            "2026-12-26T01:02:03Z started in 120ms",
            "the password was wrong",
            "ghcr.io/acme/shop-api:0.9.0",
            "at Object.<anonymous> (/app/node_modules/express/lib/router/index.js:47:12)",
        ] {
            assert_eq!(patterns(s), s);
        }
    }

    #[test]
    fn private_keys_go_as_a_block() {
        let text =
            "a\n-----BEGIN RSA PRIVATE KEY-----\nMIIE\nabcd\n-----END RSA PRIVATE KEY-----\nb";
        let clean = patterns(text);
        assert!(
            !clean.contains("MIIE") && !clean.contains("abcd"),
            "{clean}"
        );
        assert!(clean.starts_with("a\n[secret]") && clean.ends_with("\nb"));
    }
}
