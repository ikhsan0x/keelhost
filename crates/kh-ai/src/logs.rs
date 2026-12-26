//! Known phrases in an app's last log lines. The result never repeats a
//! line, only our own words for what it means: findings can be sent to the
//! LLM provider even when the owner keeps logs on the server.

struct Clue {
    any: &'static [&'static str],
    means: &'static str,
}

/// First match wins, so the more telling phrases come first.
const CLUES: &[Clue] = &[
    Clue {
        any: &["exec format error"],
        means: "The image was built for another processor type than this server's.",
    },
    Clue {
        any: &[
            "javascript heap out of memory",
            "cannot allocate memory",
            "java.lang.outofmemoryerror",
            "allowed memory size of",
        ],
        means: "The app says it ran out of memory.",
    },
    Clue {
        any: &["no space left on device", "enospc"],
        means: "The app could not write because a disk or volume is full.",
    },
    Clue {
        any: &["eaddrinuse", "address already in use"],
        means: "The app could not open its port because something in its container already uses it.",
    },
    Clue {
        any: &[
            "password authentication failed",
            "access denied for user",
            "authentication failed",
        ],
        means: "A service the app depends on, probably its database, refused its password.",
    },
    Clue {
        any: &[
            "econnrefused",
            "connection refused",
            "could not connect to server",
            "enotfound",
            "getaddrinfo",
        ],
        means: "The app could not reach a service it depends on, such as a database or an API.",
    },
    Clue {
        any: &["read-only file system", "erofs"],
        means: "The app tried to write outside its volume. Containers are read-only except for the volume and /tmp.",
    },
    Clue {
        any: &["permission denied", "eacces"],
        means: "The app is not allowed to read or write a file it needs, or to open a port below 1024.",
    },
    Clue {
        any: &[
            "cannot find module",
            "module not found",
            "modulenotfounderror",
            "classnotfoundexception",
            "command not found",
        ],
        means: "Something the app needs is missing from its image.",
    },
    Clue {
        any: &["environment variable", "missing env", "env var"],
        means: "The app mentions an environment variable. Check that all it needs are set.",
    },
];

/// What the newest telling line means, if any is known.
pub(crate) fn clue(log: &[String]) -> Option<&'static str> {
    let lower: Vec<String> = log.iter().map(|l| l.to_ascii_lowercase()).collect();
    CLUES
        .iter()
        .find(|c| {
            lower
                .iter()
                .any(|line| c.any.iter().any(|needle| line.contains(needle)))
        })
        .map(|c| c.means)
}

const LISTENING: &[&str] = &[
    "listening",
    "running on",
    "started on",
    "ready on",
    "serving",
];

/// The port the app says it listens on, from its newest such line.
pub(crate) fn announced_port(log: &[String]) -> Option<u16> {
    log.iter().rev().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        let at = LISTENING.iter().find_map(|w| lower.find(w))?;
        port_in(&lower[at..])
    })
}

/// The first number after `:` or `port ` that can be a port.
fn port_in(text: &str) -> Option<u16> {
    let after = |sep: &str| {
        text.match_indices(sep).find_map(|(i, _)| {
            let digits: String = text[i + sep.len()..]
                .chars()
                .skip_while(|c| *c == ' ')
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse::<u16>().ok().filter(|p| *p >= 80)
        })
    };
    after("port").or_else(|| after(":"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn finds_the_port_an_app_announces() {
        for (line, port) in [
            ("Server listening on port 3000", Some(3000)),
            ("Listening on http://0.0.0.0:8000/", Some(8000)),
            (
                "INFO: Uvicorn running on http://127.0.0.1:8000 (Press CTRL+C)",
                Some(8000),
            ),
            ("- ready on [::]:3000", Some(3000)),
            ("10:42:11 job started", None),
            ("listening for events", None),
        ] {
            assert_eq!(announced_port(&lines(&[line])), port, "{line}");
        }
        let two = lines(&["listening on :3000", "listening on :4000", "GET / 200"]);
        assert_eq!(announced_port(&two), Some(4000));
    }

    #[test]
    fn clues_never_repeat_the_log() {
        let log = lines(&["boom", "Error: connect ECONNREFUSED s3cret-host:5432"]);
        let means = clue(&log).unwrap();
        assert!(means.contains("could not reach"));
        assert!(!means.contains("s3cret"));
        assert_eq!(clue(&lines(&["all good"])), None);
    }
}
