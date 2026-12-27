//! Checks a Dockerfile before it is built.
//!
//! The classic builder fetches `ADD <url>` sources and base images from
//! the Docker daemon itself, on the host's network, not from inside the
//! app's network. A Dockerfile could otherwise make the daemon read a
//! cloud metadata endpoint or a service on the private network. So:
//! no remote `ADD`, no build arguments in image names, and every image
//! named in `FROM` or `COPY --from` must be a public registry reference
//! that the helper would also accept for a pull.

use kh_protocol::ImageRef;

/// Largest Dockerfile the panel reads.
pub const MAX_DOCKERFILE_BYTES: u64 = 256 * 1024;

/// Returns the first problem found, phrased for the app's owner.
pub fn check(text: &str) -> Result<(), String> {
    let mut stages: Vec<String> = Vec::new();
    let mut seen_from = false;
    for (line_no, instruction) in instructions(text)? {
        let at = |msg: String| format!("Dockerfile line {line_no}: {msg}");
        let mut words = instruction.split_whitespace();
        let Some(keyword) = words.next() else {
            continue;
        };
        let args: Vec<&str> = words.collect();
        match keyword.to_ascii_uppercase().as_str() {
            "FROM" => {
                seen_from = true;
                let mut rest = args.as_slice();
                while let Some(flag) = rest.first().filter(|a| a.starts_with("--")) {
                    if !flag.starts_with("--platform=") {
                        return Err(at(format!("FROM option {flag} is not supported")));
                    }
                    if flag.contains('$') {
                        return Err(at("FROM options may not use build arguments".into()));
                    }
                    rest = &rest[1..];
                }
                let (image, alias) = match rest {
                    [image] => (*image, None),
                    [image, as_kw, name] if as_kw.eq_ignore_ascii_case("as") => {
                        (*image, Some(*name))
                    }
                    _ => return Err(at("FROM takes an image and an optional AS name".into())),
                };
                check_image(image, &stages).map_err(at)?;
                stages.push(alias.unwrap_or("").to_ascii_lowercase());
            }
            "ADD" => {
                for src in sources(&args).map_err(at)? {
                    if src.contains("://") || src.starts_with("git@") {
                        return Err(at(
                            "ADD from a URL is not allowed; download the file in a RUN step".into(),
                        ));
                    }
                    if src.contains('$') {
                        return Err(at("ADD sources may not use variables".into()));
                    }
                }
            }
            "COPY" => {
                for flag in args.iter().take_while(|a| a.starts_with("--")) {
                    if let Some(from) = flag.strip_prefix("--from=") {
                        check_image(from, &stages).map_err(at)?;
                    }
                }
                sources(&args).map_err(at)?;
            }
            "ONBUILD" => {
                return Err(at("ONBUILD is not supported".into()));
            }
            _ if !seen_from && !keyword.eq_ignore_ascii_case("ARG") => {
                return Err(at(format!("{keyword} before the first FROM")));
            }
            _ => {}
        }
    }
    if !seen_from {
        return Err("the Dockerfile has no FROM line".into());
    }
    Ok(())
}

/// The first port that the last stage of a checked Dockerfile exposes.
pub(super) fn exposed_port(text: &str) -> Option<u16> {
    let mut port = None;
    for (_, instruction) in instructions(text).ok()? {
        let mut words = instruction.split_whitespace();
        match words.next()?.to_ascii_uppercase().as_str() {
            "FROM" => port = None,
            "EXPOSE" if port.is_none() => {
                port = words.find_map(|w| {
                    let number = w.strip_suffix("/tcp").unwrap_or(w);
                    number.parse().ok().filter(|p| *p != 0)
                });
            }
            _ => {}
        }
    }
    port
}

/// A base image or `--from` source: an earlier stage, `scratch`, or a
/// registry reference that a pull would accept.
fn check_image(raw: &str, stages: &[String]) -> Result<(), String> {
    if raw.contains('$') {
        return Err("image names may not use build arguments".into());
    }
    let lower = raw.to_ascii_lowercase();
    if lower == "scratch" || stages.iter().any(|s| !s.is_empty() && *s == lower) {
        return Ok(());
    }
    if let Ok(index) = raw.parse::<usize>() {
        return if index < stages.len() {
            Ok(())
        } else {
            Err(format!("stage {index} does not exist yet"))
        };
    }
    let image = ImageRef::parse(raw).map_err(|e| format!("image {raw:?}: {e}"))?;
    if image.is_built() {
        return Err("images of other builds cannot be used".into());
    }
    Ok(())
}

/// The source arguments of ADD/COPY (all but the last, after flags),
/// in either the plain or the JSON form.
fn sources(args: &[&str]) -> Result<Vec<String>, String> {
    let rest: Vec<&str> = args
        .iter()
        .copied()
        .skip_while(|a| a.starts_with("--"))
        .collect();
    let mut list: Vec<String> = if rest.first().is_some_and(|a| a.starts_with('[')) {
        serde_json::from_str(&rest.join(" ")).map_err(|_| "invalid JSON list".to_owned())?
    } else {
        rest.iter().map(|s| (*s).to_owned()).collect()
    };
    if list.len() < 2 {
        return Err("needs a source and a destination".into());
    }
    list.pop();
    Ok(list)
}

/// Joins continuation lines and drops comments. Parser directives other
/// than the default escape character are refused, so `\` always means a
/// line continuation here as it does for the daemon.
fn instructions(text: &str) -> Result<Vec<(usize, String)>, String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut start = 0;
    let mut in_directives = true;
    for (i, raw) in text.lines().enumerate() {
        let line_no = i + 1;
        let trimmed = raw.trim();
        if in_directives {
            if let Some(d) = trimmed.strip_prefix('#') {
                let d = d.trim().to_ascii_lowercase();
                if let Some(v) = d.strip_prefix("escape") {
                    let v = v.trim_start().trim_start_matches('=').trim();
                    if v != "\\" {
                        return Err(format!(
                            "Dockerfile line {line_no}: only the default escape character is supported"
                        ));
                    }
                }
                continue;
            }
            in_directives = false;
        }
        if current.is_empty() {
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            start = line_no;
        } else if trimmed.starts_with('#') {
            // Comments inside a continued instruction are dropped.
            continue;
        }
        if let Some(body) = trimmed.strip_suffix('\\') {
            current.push_str(body);
            current.push(' ');
        } else {
            current.push_str(trimmed);
            out.push((start, std::mem::take(&mut current)));
        }
    }
    if !current.trim().is_empty() {
        out.push((start, current));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_dockerfiles_pass() {
        for ok in [
            "FROM node:22-alpine\nWORKDIR /app\nCOPY . .\nRUN npm ci\nCMD [\"node\", \"server.js\"]\n",
            "# syntax=docker/dockerfile:1\nARG VERSION=1\nFROM golang:1.25 AS build\nCOPY . /src\nRUN go build -o /out/app ./...\n\nFROM gcr.io/distroless/static\nCOPY --from=build /out/app /app\nENTRYPOINT [\"/app\"]\n",
            "FROM scratch\nADD rootfs.tar.gz /\n",
            "FROM --platform=linux/amd64 python:3.13-slim\nRUN pip install \\\n  flask \\\n  # comment inside\n  gunicorn\nCOPY --from=0 /a /b\n",
            "FROM alpine\nADD [\"a b.txt\", \"/srv/\"]\nCOPY --from=nginx:1.27 /etc/nginx /etc/nginx\n",
        ] {
            assert_eq!(check(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn the_port_is_that_of_the_last_stage() {
        for (text, want) in [
            ("FROM a\nEXPOSE 3000\n", Some(3000)),
            (
                "FROM a\nexpose 53/udp 8080/tcp 9090\nEXPOSE 1\n",
                Some(8080),
            ),
            ("FROM a AS build\nEXPOSE 3000\nFROM b\n", None),
            ("FROM a\nEXPOSE $PORT\n", None),
            ("FROM a\nEXPOSE 0 99999\n", None),
            ("FROM a\n# EXPOSE 3000\n", None),
        ] {
            assert_eq!(exposed_port(text), want, "{text}");
        }
    }

    #[test]
    fn host_network_fetches_are_refused() {
        for (bad, why) in [
            (
                "FROM alpine\nADD https://169.254.169.254/latest/meta-data/ /m\n",
                "URL",
            ),
            ("FROM alpine\nADD http://10.0.0.5/x /x\n", "URL"),
            ("FROM alpine\nADD git@github.com:a/b.git /src\n", "URL"),
            (
                "FROM alpine\nADD [\"http://example.com/x\", \"/x\"]\n",
                "URL",
            ),
            ("FROM alpine\nADD \\\n  https://example.com/x /x\n", "URL"),
            ("FROM alpine\nARG U\nADD $U /x\n", "variables"),
            ("ARG BASE=alpine\nFROM $BASE\n", "build arguments"),
            ("FROM ${BASE:-alpine}\n", "build arguments"),
            ("FROM 127.0.0.1:5000/app\n", "image"),
            ("FROM localhost:5000/app\n", "image"),
            ("FROM 10.1.2.3/app:1\n", "image"),
            (
                "FROM keelhost.invalid/other@sha256:1111111111111111111111111111111111111111111111111111111111111111\n",
                "other builds",
            ),
            ("FROM alpine\nCOPY --from=127.0.0.1:5000/x / /\n", "image"),
            ("FROM alpine\nCOPY --from=3 / /\n", "does not exist"),
            ("# escape=`\nFROM alpine\n", "escape"),
            (
                "FROM alpine\nONBUILD ADD https://example.com/x /x\n",
                "ONBUILD",
            ),
            ("RUN id\n", "before the first FROM"),
            ("", "no FROM"),
        ] {
            let err = check(bad).expect_err(bad);
            assert!(err.contains(why), "{bad:?} gave {err:?}");
        }
    }
}
