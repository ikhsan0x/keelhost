//! How a Python app starts.
//!
//! What a project imports says little, so its files are read for the line
//! that makes the app: `app = FastAPI()`.

use crate::source::detect::start::Start;
use crate::source::tree::{Tree, join};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Django,
    /// FastAPI and others that are served by Uvicorn.
    Asgi(&'static str),
    /// Flask and others that are served by Gunicorn.
    Wsgi(&'static str),
    Streamlit,
    Plain,
}

impl Kind {
    pub(super) fn found(self) -> String {
        match self {
            Self::Django => "Django with".into(),
            Self::Asgi(name) | Self::Wsgi(name) => format!("{name} with"),
            Self::Streamlit => "Streamlit with".into(),
            Self::Plain => "an app for".into(),
        }
    }
}

#[derive(Debug)]
pub(super) struct Entry {
    pub(super) kind: Kind,
    run: Run,
    /// The port that a program names itself.
    pub(super) port: Option<u16>,
    pub(super) note: Option<String>,
    pub(super) collects_static: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Run {
    /// A line for a shell, from a `Procfile`.
    Line(String),
    /// `module:app`, and whether that is a function that makes the app.
    Uvicorn(String, bool),
    /// `module:app` or `module:create_app()`.
    Gunicorn(String),
    Streamlit(String),
    File(String),
}

const UVICORN: &str = r#"exec uvicorn "$@" --host 0.0.0.0 --port "$PORT""#;
/// Threads, because one worker alone answers one request at a time, and
/// more workers take memory and do not share what the app keeps in it.
const GUNICORN: &str =
    r#"exec gunicorn "$1" --bind "0.0.0.0:$PORT" --threads 8 --access-logfile -"#;
const STREAMLIT: &str = r#"exec streamlit run "$1" --server.address 0.0.0.0 --server.port "$PORT" --server.headless true"#;

/// Adds the server if the project does not bring it. `pip` is that of the
/// image, because some tools leave none in the environment.
const ADD_UVICORN: &str = "RUN python -c 'import uvicorn' 2>/dev/null || \
     /usr/local/bin/pip --python /opt/venv/bin/python install --no-cache-dir 'uvicorn[standard]'";
const ADD_GUNICORN: &str = "RUN python -c 'import gunicorn' 2>/dev/null || \
     /usr/local/bin/pip --python /opt/venv/bin/python install --no-cache-dir gunicorn";

impl Entry {
    fn new(kind: Kind, run: Run) -> Self {
        Self {
            kind,
            run,
            port: None,
            note: None,
            collects_static: false,
        }
    }

    pub(super) fn start(&self) -> Start {
        let shell = |script: &str, args: &[&str]| {
            Start::program(&[&["/bin/sh", "-c", script, "sh"], args].concat())
        };
        match &self.run {
            Run::Line(text) => Start::Script {
                before: None,
                text: text.clone(),
            },
            Run::Uvicorn(target, false) => shell(UVICORN, &[target]),
            Run::Uvicorn(target, true) => shell(UVICORN, &["--factory", target]),
            Run::Gunicorn(target) => shell(GUNICORN, &[target]),
            Run::Streamlit(file) => shell(STREAMLIT, &[file]),
            Run::File(file) => Start::program(&["python", file]),
        }
    }

    /// Whether this is sure to be a server, and not some program.
    pub(super) fn serves(&self) -> bool {
        !matches!(self.run, Run::File(_))
    }

    /// The start as its owner would write it, for the log.
    pub(super) fn shown(&self) -> String {
        match &self.run {
            Run::Uvicorn(target, _) => format!("uvicorn {target}"),
            Run::Gunicorn(target) => format!("gunicorn {target}"),
            Run::Streamlit(file) => format!("streamlit run {file}"),
            Run::Line(_) | Run::File(_) => self.start().shown(),
        }
    }

    /// The step that makes sure of the server.
    pub(super) fn server(&self) -> Option<&'static str> {
        match self.run {
            Run::Uvicorn(..) => Some(ADD_UVICORN),
            Run::Gunicorn(_) => Some(ADD_GUNICORN),
            _ => None,
        }
    }
}

pub(super) fn unknown() -> String {
    "Keelhost cannot tell how to start this Python app: add a Procfile with a line such as \
     `web: gunicorn shop.wsgi`, or enter a start command in the app's settings"
        .into()
}

/// What starts the app in `folder`: the `Procfile`, Django, the file that
/// makes an app, then a file that looks like the main one.
pub(super) fn find(tree: Tree<'_>, folder: &str) -> Option<Entry> {
    let files = Files::read(tree, folder);
    procfile(tree, folder)
        .or_else(|| django(tree, folder))
        .or_else(|| files.app())
        .or_else(|| files.plain())
}

fn procfile(tree: Tree<'_>, folder: &str) -> Option<Entry> {
    let text = tree.small(&join(folder, "Procfile"))?;
    let line = |name: &str| {
        let mut lines = text.lines();
        lines.find_map(|l| Some(l.trim().strip_prefix(name)?.strip_prefix(':')?.trim()))
    };
    let web = line("web").filter(|l| !l.is_empty())?;
    let mut entry = Entry::new(Kind::Plain, Run::Line(web.to_owned()));
    if line("release").is_some() {
        entry.note = Some("the release line of the Procfile is not run".into());
    }
    Some(entry)
}

/// A project with a `manage.py`, which names the settings.
fn django(tree: Tree<'_>, folder: &str) -> Option<Entry> {
    let manage = tree.small(&join(folder, "manage.py"))?;
    let after = manage.split_once("DJANGO_SETTINGS_MODULE")?.1;
    let settings = after.split(['"', '\'']).find(|s| s.contains('.'))?;
    let package = settings.split('.').next().filter(|p| is_name(p))?;
    let has = |name: &str| tree.is_file(&join(folder, &format!("{package}/{name}.py")));
    let path = format!("{}.py", settings.replace('.', "/"));
    let mut texts: Vec<String> = tree.small(&join(folder, &path)).into_iter().collect();
    for (name, is_dir) in tree.list(&join(folder, &format!("{package}/settings"))) {
        if !is_dir && name.ends_with(".py") {
            texts.extend(tree.small(&join(folder, &format!("{package}/settings/{name}"))));
        }
    }
    let says = |word: &str| texts.iter().any(|t| t.lines().any(|l| l.starts_with(word)));
    let run = if has("asgi") && (says("ASGI_APPLICATION") || !has("wsgi")) {
        Run::Uvicorn(format!("{package}.asgi:application"), false)
    } else if has("wsgi") {
        Run::Gunicorn(format!("{package}.wsgi:application"))
    } else {
        return None;
    };
    let mut entry = Entry::new(Kind::Django, run);
    entry.collects_static = says("STATIC_ROOT");
    entry.note = Some(
        "migrations are not run by themselves; run `python manage.py migrate` as a scheduled \
         task, or in the start command"
            .into(),
    );
    Some(entry)
}

/// Classes that make an app, and what serves it.
const ASGI: [&str; 5] = ["FastAPI", "Starlette", "Litestar", "Quart", "FastHTML"];
const WSGI: [&str; 2] = ["Flask", "Bottle"];
/// Functions that make one, by the usual names.
const FACTORIES: [&str; 3] = ["create_app", "make_app", "get_app"];

/// The Python files an app may start in, with their text.
struct Files(Vec<(String, String)>);

impl Files {
    fn read(tree: Tree<'_>, folder: &str) -> Self {
        const MAX_BYTES: u64 = 256 * 1024;
        const MAX_FILES: usize = 300;
        const USUAL: [&str; 9] = [
            "main",
            "app",
            "server",
            "asgi",
            "wsgi",
            "api",
            "run",
            "application",
            "__init__",
        ];
        const OTHER: [&str; 5] = ["tests", "test", "docs", "examples", "scripts"];
        let mut paths = tree.files_below(folder, |name| name.ends_with(".py"));
        paths.retain(|p| {
            let (at, name) = p.rsplit_once('/').unwrap_or(("", p));
            at.split('/').count() <= 3
                && !at.split('/').any(|part| OTHER.contains(&part))
                && !name.starts_with("test_")
                && p.split('/')
                    .all(|part| is_name(part.trim_end_matches(".py")))
        });
        // The nearest to the top comes first, then by name.
        paths.sort_by_key(|p| {
            let stem = p.rsplit('/').next().unwrap_or(p).trim_end_matches(".py");
            let rank = USUAL.iter().position(|u| *u == stem);
            (p.matches('/').count(), rank.unwrap_or(USUAL.len()))
        });
        let files = paths.into_iter().take(MAX_FILES).filter_map(|p| {
            let text = tree.text(&join(folder, &p), MAX_BYTES).ok()?;
            Some((p, text))
        });
        Self(files.collect())
    }

    /// The file that makes an app when it is imported, or that has a
    /// function for it.
    fn app(&self) -> Option<Entry> {
        let made = self.0.iter().find_map(|(path, text)| {
            let (name, class) = assigned(text, class)?;
            Some(served(
                class,
                format!("{}:{name}", self.module(path)),
                false,
            ))
        });
        if made.is_some() {
            return made;
        }
        // What the function makes shows only inside of it.
        let class = self.0.iter().find_map(|(_, text)| {
            let mut lines = text.lines().map(str::trim);
            lines.find_map(|l| class(call_in(l.split_once('=')?.1)?))
        });
        if let Some(class) = class {
            let factory = |call: &str| FACTORIES.contains(&call).then_some(());
            let made = self.0.iter().find_map(|(path, text)| {
                let (name, ()) = assigned(text, factory)?;
                Some(served(
                    class,
                    format!("{}:{name}", self.module(path)),
                    false,
                ))
            });
            let named = self.0.iter().find_map(|(path, text)| {
                let name = FACTORIES.iter().find(|f| makes_app(text, f))?;
                Some(served(class, format!("{}:{name}", self.module(path)), true))
            });
            return made.or(named);
        }
        let streamlit = |text: &str| text.lines().any(|l| l.starts_with("import streamlit"));
        let (path, _) = self.0.iter().find(|(_, text)| streamlit(text))?;
        Some(Entry::new(Kind::Streamlit, Run::Streamlit(path.clone())))
    }

    /// A program that starts by itself.
    fn plain(&self) -> Option<Entry> {
        const NAMES: [&str; 8] = [
            "main.py",
            "app.py",
            "server.py",
            "run.py",
            "start.py",
            "bot.py",
            "src/main.py",
            "src/app.py",
        ];
        let mut names = NAMES.iter();
        let (path, text) = names.find_map(|n| self.0.iter().find(|(path, _)| path == n))?;
        let mut entry = Entry::new(Kind::Plain, Run::File(path.clone()));
        entry.port = written_port(text);
        Some(entry)
    }

    /// The name a file is imported by. `src` counts as a folder to import
    /// from, unless it is a package itself.
    fn module(&self, path: &str) -> String {
        let is_package = self.0.iter().any(|(p, _)| p == "src/__init__.py");
        let path = path
            .strip_prefix("src/")
            .filter(|_| !is_package)
            .unwrap_or(path);
        let path = path.trim_end_matches(".py");
        path.trim_end_matches("/__init__").replace('/', ".")
    }
}

fn served(kind: Kind, target: String, factory: bool) -> Entry {
    let run = match kind {
        Kind::Wsgi(_) if factory => Run::Gunicorn(format!("{target}()")),
        Kind::Wsgi(_) => Run::Gunicorn(target),
        _ => Run::Uvicorn(target, factory),
    };
    Entry::new(kind, run)
}

fn class(call: &str) -> Option<Kind> {
    let in_list = |list: &[&'static str]| list.iter().find(|c| **c == call).copied();
    in_list(&ASGI)
        .map(Kind::Asgi)
        .or_else(|| in_list(&WSGI).map(Kind::Wsgi))
}

/// A name that can be part of an import.
fn is_name(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.starts_with(|c: char| c.is_ascii_digit())
        && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// What is called in ` fastapi.FastAPI(title="x")`: `FastAPI`.
fn call_in(right: &str) -> Option<&str> {
    let name = right.trim().split_once('(')?.0;
    Some(name.rsplit('.').next().unwrap_or(name))
}

/// The first `name = Call(…)` of a file, outside of any function, whose
/// call `wanted` knows.
fn assigned<T>(text: &str, wanted: impl Fn(&str) -> Option<T>) -> Option<(&str, T)> {
    text.lines().find_map(|line| {
        let (left, right) = line.split_once('=')?;
        // `app: FastAPI = FastAPI()`; a line in a function starts with a space.
        let name = left.split(':').next().unwrap_or(left).trim_end();
        Some((name, wanted(call_in(right)?)?)).filter(|(name, _)| is_name(name))
    })
}

/// Whether a file has a function of this name that needs no arguments.
fn makes_app(text: &str, name: &str) -> bool {
    text.lines().any(|line| {
        let rest = line.strip_prefix("def ").and_then(|l| l.strip_prefix(name));
        let Some(rest) = rest.and_then(|r| r.strip_prefix('(')) else {
            return false;
        };
        let Some((arguments, _)) = rest.rsplit_once(')') else {
            return false;
        };
        let mut each = arguments.split(',').map(str::trim);
        each.all(|a| a.is_empty() || a.starts_with('*') || a.contains('='))
    })
}

/// The number in `port=5000`, unless the program reads `PORT`.
fn written_port(text: &str) -> Option<u16> {
    if text.contains("PORT") {
        return None;
    }
    text.match_indices("port").find_map(|(at, word)| {
        let rest = text[at + word.len()..].trim_start().strip_prefix('=')?;
        let rest = rest.trim_start();
        let end = rest.find(|c: char| !c.is_ascii_digit());
        rest[..end.unwrap_or(rest.len())]
            .parse()
            .ok()
            .filter(|p| *p != 0)
    })
}

#[cfg(test)]
mod tests;
