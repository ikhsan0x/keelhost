//! The command that starts an app.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Start {
    /// A program and its arguments.
    Program(Vec<String>),
    /// The text of a script, and of the one that has to run before it. A
    /// shell runs it without the package manager, which would otherwise
    /// stay in memory next to the app and not pass on a stop signal.
    Script {
        before: Option<String>,
        text: String,
    },
}

impl Start {
    pub(crate) fn program(words: &[&str]) -> Self {
        Self::Program(words.iter().map(|w| (*w).to_owned()).collect())
    }

    /// The words for `CMD`.
    pub(crate) fn words(&self) -> Vec<String> {
        const BOTH: &str = r#"/bin/sh -c "$1" && exec /bin/sh -c "$2""#;
        match self {
            Self::Program(words) => words.clone(),
            Self::Script { before: None, text } => ["/bin/sh", "-c", &in_place_of_shell(text)]
                .map(str::to_owned)
                .to_vec(),
            Self::Script {
                before: Some(before),
                text,
            } => [
                "/bin/sh",
                "-c",
                BOTH,
                "sh",
                before,
                &in_place_of_shell(text),
            ]
            .map(str::to_owned)
            .to_vec(),
        }
    }

    /// As the owner would write it, for the log.
    pub(crate) fn shown(&self) -> String {
        match self {
            Self::Program(words) => words.join(" "),
            Self::Script { text, .. } => text.clone(),
        }
    }

    /// The port that is written into the command, if any: `-p 4000`.
    pub(crate) fn port(&self) -> Option<u16> {
        let shown = self.shown();
        let words: Vec<&str> = shown.split_whitespace().collect();
        let number = |raw: &str| raw.parse().ok().filter(|p| *p != 0);
        words.iter().enumerate().find_map(|(i, word)| {
            let joined = |keys: &[&str]| keys.iter().find_map(|k| word.strip_prefix(k));
            match *word {
                "-p" | "--port" => number(words.get(i + 1)?),
                // An address: `-b 0.0.0.0:5000`.
                "-b" | "--bind" => number(words.get(i + 1)?.rsplit_once(':')?.1),
                _ => joined(&["--port=", "PORT=", "-p="])
                    .or_else(|| joined(&["--bind="])?.rsplit_once(':').map(|(_, port)| port))
                    .and_then(number),
            }
        })
    }
}

/// Lets the last command of a script take the place of the shell, so that
/// the signal to stop reaches the app. A script that does more than run
/// commands one after the other is left as it is.
fn in_place_of_shell(script: &str) -> String {
    let (first, last) = match script.rfind("&&") {
        Some(at) => script.split_at(at + 2),
        None => ("", script),
    };
    let quotes = |q| last.matches(q).count() % 2 == 0;
    let plain = !last.contains(|c: char| c.is_control() || ";|&<>(){}#`\\!".contains(c));
    let program = last.split_whitespace().next().unwrap_or_default();
    let builtin = matches!(
        program,
        "" | "." | "source" | "cd" | "export" | "set" | "exec" | "eval" | "if" | "while" | "for"
    );
    if !plain || builtin || !quotes('"') || !quotes('\'') {
        return script.to_owned();
    }
    // `env` takes the `NAME=value` that may come first.
    let space = if first.is_empty() { "" } else { " " };
    format!("{first}{space}exec env {}", last.trim_start())
}

/// What the build log says about the start.
pub(crate) fn note(shown: &str, port: u16) -> String {
    format!(
        "it starts with `{shown}` and has to listen on port {port}, which is also in the PORT \
         variable"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_takes_the_place_of_the_shell() {
        for (script, want) in [
            ("node server.js", "exec env node server.js"),
            (
                "A=\"x y\" node . -p $PORT",
                "exec env A=\"x y\" node . -p $PORT",
            ),
            (
                "cd api && node index.js",
                "cd api && exec env node index.js",
            ),
        ] {
            assert_eq!(in_place_of_shell(script), want);
        }
        for same in [
            "exec node .",
            "node a.js & node b.js",
            "node a.js; echo done",
            "node a.js || true",
            "sh -c \"a && b\"",
            "node a.js && cd ..",
            "node . | tee log",
            "",
        ] {
            assert_eq!(in_place_of_shell(same), same);
        }
    }

    #[test]
    fn a_port_in_the_command_is_seen() {
        let port = |text: &str| {
            Start::Script {
                before: None,
                text: text.into(),
            }
            .port()
        };
        assert_eq!(port("next start -p 4000"), Some(4000));
        assert_eq!(port("serve --port=5000 dist"), Some(5000));
        assert_eq!(port("PORT=6000 node ."), Some(6000));
        assert_eq!(port("gunicorn -b 0.0.0.0:7000 app:app"), Some(7000));
        assert_eq!(port("gunicorn --bind=:7001 app:app"), Some(7001));
        assert_eq!(port("gunicorn -b :$PORT app:app"), None);
        assert_eq!(port("next start -p $PORT"), None);
        assert_eq!(port("next start -p"), None);
        assert_eq!(port("node -p 0"), None);
    }
}
