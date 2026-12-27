//! The command that starts a project.

use super::framework::{Framework, Output};
use super::manager::{Kind, Manager};
use super::manifest::Manifest;
use crate::source::tree::{Tree, join};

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
    fn program(words: &[&str]) -> Self {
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
            let joined = ["--port=", "PORT=", "-p="]
                .iter()
                .find_map(|key| word.strip_prefix(key));
            match *word {
                "-p" | "--port" => number(words.get(i + 1)?),
                _ => number(joined?),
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

/// Starts of commands that only serve a developer. The files they would
/// serve are built and served by Caddy instead.
const DEV_SERVERS: [&[&str]; 23] = [
    &["vite"],
    &["react-scripts", "start"],
    &["ng", "serve"],
    &["vue-cli-service", "serve"],
    &["docusaurus", "start"],
    &["docusaurus", "serve"],
    &["gatsby", "develop"],
    &["gatsby", "serve"],
    &["astro", "dev"],
    &["astro", "preview"],
    &["next", "dev"],
    &["nuxt", "dev"],
    &["nuxt", "preview"],
    &["nuxi", "dev"],
    &["nuxi", "preview"],
    &["vitepress", "dev"],
    &["vitepress", "preview"],
    &["eleventy"],
    &["parcel"],
    &["webpack", "serve"],
    &["webpack-dev-server"],
    &["rsbuild", "dev"],
    &["rsbuild", "preview"],
];

/// Whether what a script does last is to run a development server.
fn is_dev_server(script: &str) -> bool {
    let last = script.rsplit("&&").next().unwrap_or(script);
    let mut words: Vec<&str> = last.split_whitespace().collect();
    // `PORT=3000 npx cross-env X=1 vite` runs vite.
    let wrapper = |w: &str| {
        w.contains('=') || matches!(w, "npx" | "bunx" | "cross-env" | "env" | "exec" | "--bun")
    };
    while words.first().is_some_and(|w| wrapper(w)) {
        words.remove(0);
    }
    DEV_SERVERS.iter().any(|dev| words.starts_with(dev))
}

/// Files that hold the server of a project that has no script for it.
const ENTRIES: [&str; 12] = [
    "server.js",
    "index.js",
    "app.js",
    "main.js",
    "server.mjs",
    "index.mjs",
    "src/server.js",
    "src/index.js",
    "src/app.js",
    "src/main.js",
    "src/index.mjs",
    "src/server.mjs",
];
/// Bun runs TypeScript as it is.
const BUN_ENTRIES: [&str; 8] = [
    "index.ts",
    "server.ts",
    "app.ts",
    "main.ts",
    "src/index.ts",
    "src/server.ts",
    "src/app.ts",
    "src/main.ts",
];

/// How the project starts, by itself: its `start` script, then what its
/// framework needs, then the file that `main` names or that looks like a
/// server. `None` if it is files, or nothing that starts.
pub(crate) fn find(
    tree: Tree<'_>,
    folder: &str,
    manifest: &Manifest,
    manager: &Manager,
    framework: Option<&Framework>,
) -> Option<Start> {
    let makes_files = framework.is_some_and(|f| matches!(f.output, Output::Files { .. }));
    let own = manifest
        .script("start")
        .filter(|s| !(is_dev_server(s) || makes_files && s.contains("next start")));
    // Angular calls the script of its server `serve:ssr:<project>`.
    let own = own.or_else(|| {
        let mut scripts = manifest.scripts();
        scripts.find_map(|(name, text)| name.starts_with("serve:ssr").then_some(text))
    });
    if let Some(script) = own {
        return Some(from_script(manifest, manager, script));
    }
    if let Some(framework) = framework {
        let Output::Server(words) = framework.output else {
            return None;
        };
        return Some(match manager.plug_and_play {
            true => Start::program(&[&["yarn"], words].concat()),
            false => Start::program(words),
        });
    }
    let is_bun = manager.kind == Kind::Bun;
    let entry = main_file(tree, folder, manifest).or_else(|| {
        let more = BUN_ENTRIES.iter().filter(|_| is_bun);
        ENTRIES
            .iter()
            .chain(more)
            .find(|name| tree.is_file(&join(folder, name)))
            .map(|name| (*name).to_owned())
    })?;
    let words: &[&str] = match (is_bun, manager.plug_and_play) {
        (true, _) => &["bun", &entry],
        (false, true) => &["yarn", "node", &entry],
        (false, false) => &["node", &entry],
    };
    Some(Start::program(words))
}

fn from_script(manifest: &Manifest, manager: &Manager, text: &str) -> Start {
    let before = manifest.script("prestart");
    let all = format!("{} {text}", before.unwrap_or_default());
    // These only work when the package manager runs the script.
    if manager.plug_and_play || all.contains("npm_") {
        return Start::Program(manager.run("start"));
    }
    Start::Script {
        before: before.map(str::to_owned),
        text: text.to_owned(),
    }
}

/// `main`, if it is a file here or one that the build makes.
fn main_file(tree: Tree<'_>, folder: &str, manifest: &Manifest) -> Option<String> {
    let main = manifest.text(&["main"])?.trim_start_matches("./");
    kh_core::source::check_repo_path(main).ok()?;
    let built = manifest.script("build").is_some()
        && ["dist/", "build/", "out/", "lib/"]
            .iter()
            .any(|f| main.starts_with(f));
    (built || tree.is_file(&join(folder, main))).then(|| main.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn start(files: &[&str], manifest: Value) -> Option<Start> {
        let dir = tempfile::tempdir().unwrap();
        for name in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let tree = Tree::new(dir.path());
        let manifest = Manifest::of(manifest);
        let manager = Manager::detect(tree, "", &manifest);
        let framework = Framework::detect(tree, "", &manifest);
        find(tree, "", &manifest, &manager, framework.as_ref())
    }

    fn shown(files: &[&str], manifest: Value) -> Option<String> {
        start(files, manifest).map(|s| s.shown())
    }

    #[test]
    fn a_start_script_comes_first() {
        let m = json!({"scripts": {"start": "node dist/main"}, "main": "index.js"});
        assert_eq!(shown(&["index.js"], m).as_deref(), Some("node dist/main"));
        let m = json!({"scripts": {"prestart": "migrate", "start": "next start"},
            "dependencies": {"next": "16"}});
        let words = start(&[], m).unwrap().words();
        assert_eq!(words[3..], ["sh", "migrate", "exec env next start"]);
        let m = json!({"scripts": {"start": "node . $npm_package_version"}});
        assert_eq!(shown(&[], m).as_deref(), Some("npm run start"));
    }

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
    fn development_servers_are_not_started() {
        for script in [
            "vite",
            "vite --host 0.0.0.0",
            "npm run build && vite preview",
            "PORT=3000 npx cross-env A=1 vite preview",
            "bunx --bun vite dev",
        ] {
            let m = json!({"scripts": {"start": script}, "devDependencies": {"vite": "8"}});
            assert_eq!(start(&[], m), None, "{script}");
        }
        assert!(is_dev_server("react-scripts start") && is_dev_server("ng serve --open"));
        assert!(!is_dev_server("vitest") && !is_dev_server("node server.js"));
        // The template of a Next.js app keeps this script when it exports.
        let export = Framework {
            name: "Next.js",
            output: Output::Files {
                folders: &["out"],
                one_page: false,
            },
            build: &[],
            folder: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let tree = Tree::new(dir.path());
        let m = Manifest::of(json!({"scripts": {"start": "next start"}}));
        let manager = Manager::detect(tree, "", &m);
        assert_eq!(find(tree, "", &m, &manager, Some(&export)), None);
    }

    #[test]
    fn frameworks_and_files_fill_in() {
        let deps = |names: &[&str]| {
            let map: serde_json::Map<_, _> = names
                .iter()
                .map(|n| ((*n).to_owned(), json!("*")))
                .collect();
            json!({ "dependencies": map })
        };
        assert_eq!(
            shown(&[], deps(&["@sveltejs/kit", "@sveltejs/adapter-node"])).as_deref(),
            Some("node build")
        );
        assert_eq!(shown(&["index.js"], deps(&["vite"])), None);
        assert_eq!(
            shown(&["src/index.js"], deps(&["express"])).as_deref(),
            Some("node src/index.js")
        );
        assert_eq!(shown(&["src/index.ts"], deps(&["express"])), None);
        assert_eq!(
            shown(&["src/index.ts", "bun.lock"], deps(&["elysia"])).as_deref(),
            Some("bun src/index.ts")
        );
        let ssr = json!({"scripts": {"start": "ng serve", "serve:ssr:shop": "node dist/x.mjs"},
            "dependencies": {"@angular/core": "22"}});
        assert_eq!(shown(&[], ssr).as_deref(), Some("node dist/x.mjs"));
    }

    #[test]
    fn main_has_to_be_a_file_of_the_app() {
        let main = |m: &str| json!({"main": m, "scripts": {"build": "tsc"}});
        assert_eq!(
            shown(&["a/b.js"], main("./a/b.js")).as_deref(),
            Some("node a/b.js")
        );
        assert_eq!(
            shown(&[], main("dist/index.js")).as_deref(),
            Some("node dist/index.js")
        );
        for bad in ["missing.js", "../x.js", "/etc/passwd", "a b", "-e"] {
            assert_eq!(shown(&[], main(bad)), None, "{bad}");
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
        assert_eq!(port("next start -p $PORT"), None);
        assert_eq!(port("next start -p"), None);
        assert_eq!(port("node -p 0"), None);
    }
}
