//! Turns Docker's log stream into lines that are safe to hand to the panel
//! (ADR-0016): no terminal escapes, no values from the container's own
//! environment, and small enough for one answer frame.

use kh_protocol::{LogLine, LogStream};
use serde_json::Value;

/// Serialized size of all lines in one answer; the rest of the 64 KiB frame
/// is left for the envelope.
pub const MAX_ANSWER_BYTES: usize = 48 * 1024;

/// Shorter environment values are left alone: `true`, `8080` or `info`
/// match everywhere and are not secrets worth hiding.
pub const MIN_REDACTED: usize = 6;

/// One line as Docker stored it, before cleaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawLine {
    pub stream: LogStream,
    pub at: String,
    pub text: String,
}

/// Splits off the timestamp Docker puts in front of every entry.
fn split_timestamp(entry: &str) -> (&str, &str) {
    let (first, rest) = entry.split_once(' ').unwrap_or((entry, ""));
    let looks_right = (20..=LogLine::MAX_AT).contains(&first.len())
        && first.as_bytes()[0].is_ascii_digit()
        && first
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b':' | b'.' | b'+' | b'T' | b'Z'));
    if looks_right {
        (first, rest)
    } else {
        ("", entry)
    }
}

/// Reads the multiplexed stream: an 8-byte header (stream, three zeros,
/// big-endian length) before each entry. Docker splits long lines into
/// entries of 16 KiB; only the last one ends in a newline, so the parts are
/// joined again. A malformed or cut-off stream ends the list.
pub fn parse_log_stream(mut body: &[u8]) -> Vec<RawLine> {
    let mut lines: Vec<RawLine> = Vec::new();
    // Index of the line that still waits for its end, per stream.
    let mut open: [Option<usize>; 2] = [None, None];
    while let Some((header, rest)) = body.split_first_chunk::<8>() {
        let (stream, slot) = match header {
            [1, 0, 0, 0, ..] => (LogStream::Stdout, 0),
            [2, 0, 0, 0, ..] => (LogStream::Stderr, 1),
            _ => break,
        };
        let [_, _, _, _, a, b, c, d] = *header;
        let len = usize::try_from(u32::from_be_bytes([a, b, c, d])).unwrap_or(usize::MAX);
        let (payload, rest) = rest.split_at(len.min(rest.len()));
        body = rest;
        let ended = payload.ends_with(b"\n");
        let entry = String::from_utf8_lossy(payload);
        let (at, text) = split_timestamp(entry.trim_end_matches('\n'));
        let index = match open[slot] {
            Some(i) => {
                lines[i].text.push_str(text);
                i
            }
            None => {
                lines.push(RawLine {
                    stream,
                    at: at.to_owned(),
                    text: text.to_owned(),
                });
                lines.len() - 1
            }
        };
        open[slot] = (!ended).then_some(index);
    }
    lines
}

/// Removes terminal colour and cursor sequences and every other control
/// character except tab.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            // Parameters end at the first byte in `@` to `~`.
            for p in chars.by_ref() {
                if ('@'..='~').contains(&p) {
                    break;
                }
            }
        } else if c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// The password in `scheme://user:password@host`, which programs like to
/// print without the rest of the URL.
fn url_password(value: &str) -> Option<&str> {
    let authority = value.split_once("://")?.1;
    let end = authority.find(['/', '?', '#']).unwrap_or(authority.len());
    let (userinfo, _) = authority[..end].rsplit_once('@')?;
    Some(userinfo.split_once(':')?.1)
}

/// Replaces values from a container's environment with `[NAME]`.
#[derive(Debug, Default)]
pub struct Redactor {
    /// (value, replacement), longest value first.
    pieces: Vec<(String, String)>,
}

impl Redactor {
    /// `info` is the container's inspect answer. Its `Config.Env` is what
    /// the process really got, even if the panel's copy changed since.
    pub fn from_inspect(info: &Value) -> Self {
        let env = info
            .get("Config")
            .and_then(|c| c.get("Env"))
            .and_then(Value::as_array);
        let mut pieces = Vec::new();
        for (name, value) in env
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str()?.split_once('='))
        {
            // A value with several lines is logged as several lines.
            for piece in value.lines().chain(url_password(value)) {
                let piece = clean(piece).trim().to_owned();
                if piece.len() >= MIN_REDACTED {
                    pieces.push((piece, format!("[{name}]")));
                }
            }
        }
        pieces.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.cmp(b)));
        pieces.dedup_by(|a, b| a.0 == b.0);
        Self { pieces }
    }

    /// Cleans, redacts, then shortens. In that order: cutting first could
    /// leave half a secret that no longer matches.
    fn line(&self, text: &str) -> String {
        let longest = self.pieces.first().map_or(0, |(p, _)| p.len());
        let mut text = clean(text);
        let keep = 4 * LogLine::MAX_TEXT + longest;
        let cut = text.len() > keep;
        if cut {
            text.truncate(text.floor_char_boundary(keep));
        }
        for (piece, name) in &self.pieces {
            if text.contains(piece.as_str()) {
                text = text.replace(piece.as_str(), name);
            }
        }
        if cut {
            // The end may hold the start of a value that was cut above.
            let end = text.len().saturating_sub(longest);
            text.truncate(text.floor_char_boundary(end));
        }
        text.chars().take(LogLine::MAX_TEXT).collect()
    }
}

/// The newest lines that fit one answer, oldest first, and whether older
/// ones were left out.
pub fn answer(raw: &[RawLine], redactor: &Redactor) -> (Vec<LogLine>, bool) {
    let mut out = Vec::new();
    let mut size = 0;
    for line in raw.iter().rev() {
        let line = LogLine {
            stream: line.stream,
            at: line.at.clone(),
            text: redactor.line(&line.text),
        };
        size += serde_json::to_string(&line).map_or(MAX_ANSWER_BYTES, |s| s.len() + 1);
        if size > MAX_ANSWER_BYTES {
            break;
        }
        out.push(line);
    }
    out.reverse();
    let truncated = out.len() < raw.len();
    (out, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AT: &str = "2026-12-21T10:00:00.123456789Z";

    fn frame(stream: u8, payload: &str) -> Vec<u8> {
        let mut f = vec![stream, 0, 0, 0];
        f.extend(u32::try_from(payload.len()).unwrap().to_be_bytes());
        f.extend(payload.as_bytes());
        f
    }

    fn raw(text: &str) -> RawLine {
        RawLine {
            stream: LogStream::Stdout,
            at: AT.into(),
            text: text.into(),
        }
    }

    fn redactor(env: &[&str]) -> Redactor {
        Redactor::from_inspect(&json!({"Config": {"Env": env}}))
    }

    #[test]
    fn entries_are_split_and_long_lines_joined() {
        let body = [
            frame(1, &format!("{AT} hello world\n")),
            frame(1, &format!("{AT} first ")),
            frame(2, &format!("{AT} oops\n")),
            frame(1, &format!("{AT} second\n")),
            frame(1, "no timestamp\n"),
        ]
        .concat();
        let lines = parse_log_stream(&body);
        let texts: Vec<_> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            ["hello world", "first second", "oops", "no timestamp"]
        );
        assert_eq!(lines[0].at, AT);
        assert_eq!(lines[2].stream, LogStream::Stderr);
        assert_eq!(lines[3].at, "");
    }

    #[test]
    fn broken_streams_end_the_list() {
        let mut body = frame(1, "ok\n");
        body.extend(b"garbage that is no header");
        assert_eq!(parse_log_stream(&body).len(), 1);
        let cut = &frame(1, "a longer line\n")[..12];
        assert_eq!(parse_log_stream(cut)[0].text, "a lo");
        assert!(parse_log_stream(&[1, 0, 0]).is_empty());
    }

    #[test]
    fn terminal_escapes_are_removed() {
        let r = Redactor::default();
        assert_eq!(r.line("\u{1b}[1;31mred\u{1b}[0m\u{7}\tok\r"), "red\tok");
        assert_eq!(r.line("end \u{1b}["), "end ");
    }

    #[test]
    fn environment_values_are_replaced() {
        let r = redactor(&[
            "API_KEY=sk-live-12345",
            "DATABASE_URL=postgres://app:hunter22@db:5432/app",
            "PEM=-----BEGIN KEY-----\nMIIBVgIBADAN\n-----END KEY-----",
            "PORT=8080",
        ]);
        assert_eq!(r.line("key=sk-live-12345!"), "key=[API_KEY]!");
        assert_eq!(
            r.line("url postgres://app:hunter22@db:5432/app"),
            "url [DATABASE_URL]"
        );
        assert_eq!(
            r.line("login with hunter22 failed"),
            "login with [DATABASE_URL] failed"
        );
        assert_eq!(r.line("MIIBVgIBADAN"), "[PEM]");
        assert_eq!(r.line("listening on 8080"), "listening on 8080");
        // Colour codes inside a value do not hide it.
        assert_eq!(r.line("sk-live\u{1b}[0m-12345"), "[API_KEY]");
    }

    #[test]
    fn a_long_line_never_ends_in_half_a_secret() {
        let secret = "s3cret-".repeat(40);
        let r = redactor(&[&format!("TOKEN={secret}")]);
        for pad in 0..LogLine::MAX_TEXT * 5 {
            // Every position is slow; a step that is prime to the lengths.
            if pad % 37 != 0 {
                continue;
            }
            let line = r.line(&format!(
                "{}{secret}{}",
                "x".repeat(pad),
                "y".repeat(20_000)
            ));
            assert!(!line.contains("s3cret"), "{pad}");
            assert!(line.chars().count() <= LogLine::MAX_TEXT);
        }
        // Many secrets shrink the text a lot; the cut end still stays out.
        let line = r.line(&secret.repeat(200));
        assert!(!line.contains("s3cret"), "{line}");
    }

    #[test]
    fn the_newest_lines_fit_one_answer() {
        let lines: Vec<_> = (0..500)
            .map(|i| raw(&format!("{i} {}", "\"\\".repeat(200))))
            .collect();
        let (out, truncated) = answer(&lines, &Redactor::default());
        assert!(truncated);
        assert!(out.last().unwrap().text.starts_with("499 "));
        let size = serde_json::to_string(&out).unwrap().len();
        assert!(size <= MAX_ANSWER_BYTES + 2, "{size}");
        assert!(size > MAX_ANSWER_BYTES / 2, "{size}");
        assert_eq!(answer(&lines[..3], &Redactor::default()).0.len(), 3);
    }
}
