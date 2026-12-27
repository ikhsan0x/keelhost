//! Python apps (ADR-0032).
//!
//! The packages go into an environment outside the app's folder, so what a
//! repository holds cannot take its place.

mod entry;
mod installer;

use std::collections::BTreeMap;

use kh_core::source::BuildHints;

use self::entry::{Entry, Kind};
use self::installer::Installer;
use super::Recipe;
use super::dockerfile::{Dockerfile, Image};
use super::settings::{first_line, tool_version, value};
use super::start::{Start, note};
use super::version::{Version, choose};
use crate::source::tree::{Tree, join};

const PYTHON: &str = "docker.io/library/python";
const PORT: u16 = 8000;

/// Release lines in the order they are preferred. The first is not the
/// newest: it is the one that most packages have a ready build for, also in
/// the versions of an older lock file.
const LINES: [Version; 8] = [
    Version::pair(3, 13),
    Version::pair(3, 14),
    Version::pair(3, 12),
    Version::pair(3, 11),
    Version::pair(3, 15),
    Version::pair(3, 10),
    Version::pair(3, 9),
    Version::pair(3, 8),
];

/// `HOME` is where many packages keep a cache. An app cannot tell by the
/// address of a request that it came through Caddy, so it is told to
/// believe what Caddy says about it.
const SETTINGS: &str = "ENV HOME=/tmp PYTHONUNBUFFERED=1 PIP_DISABLE_PIP_VERSION_CHECK=1 \
     PIP_ROOT_USER_ACTION=ignore FORWARDED_ALLOW_IPS=*";

/// Collects the files that Django serves, if the project does that. It can
/// fail for want of a variable that is only there when the app runs.
const COLLECT_STATIC: &str = "RUN python manage.py collectstatic --noinput || \
     echo \"Keelhost: collectstatic failed; going on without it\"";

pub(crate) fn detect(tree: Tree<'_>, hints: &BuildHints) -> Result<Option<Recipe>, String> {
    let folder = hints.folder.as_str();
    let is_js = tree.is_file(&join(folder, "package.json"));
    let Some(installer) = Installer::find(tree, folder) else {
        // One file without packages is an app too, unless it is a helper
        // in a project of another kind.
        let alone = ["main.py", "app.py", "manage.py"];
        let named = alone.iter().any(|f| tree.is_file(&join(folder, f)));
        return match named && !is_js {
            true => recipe(tree, hints, &Installer::none(folder)).map(Some),
            false => Ok(None),
        };
    };
    // Many projects in JavaScript have a few helpers in Python.
    if is_js && !entry::find(tree, folder).is_some_and(|e| e.serves()) {
        return Ok(None);
    }
    recipe(tree, hints, &installer).map(Some)
}

/// The version a project asks for, and a note if none fits.
fn version(tree: Tree<'_>, folders: [&str; 2]) -> (Version, Option<String>) {
    let texts = |name: &'static str| {
        let files = folders.into_iter();
        files.filter_map(move |f| tree.small(&join(f, name)))
    };
    let file = |name| texts(name).map(|t| first_line(&t)).find(|l| !l.is_empty());
    let table = |name, table: &str, key| texts(name).find_map(|t| value(&t, table, key));
    let asked = file(".python-version")
        // Heroku writes `python-3.13.1`.
        .or_else(|| Some(file("runtime.txt")?.replace("python-", "")))
        .or_else(|| tool_version(tree, folders, &["python"]))
        .or_else(|| table("pyproject.toml", "project", "requires-python"))
        .or_else(|| table("pyproject.toml", "tool.poetry.dependencies", "python"))
        .or_else(|| table("Pipfile", "requires", "python_full_version"))
        .or_else(|| table("Pipfile", "requires", "python_version"));
    let Some(asked) = asked else {
        return (LINES[0], None);
    };
    match choose(&asked, LINES).filter(|v| v.major == 3) {
        Some(v) => (v, None),
        None => (
            LINES[0],
            Some(format!(
                "Keelhost does not understand the Python version {asked:?} and uses {}",
                LINES[0]
            )),
        ),
    }
}

fn recipe(tree: Tree<'_>, hints: &BuildHints, installer: &Installer) -> Result<Recipe, String> {
    let folder = hints.folder.as_str();
    let entry = match hints.start_command.is_empty() {
        true => Some(entry::find(tree, folder).ok_or_else(entry::unknown)?),
        false => None,
    };
    let start = entry
        .as_ref()
        .map_or_else(|| Start::Program(hints.start_command.clone()), Entry::start);
    let kind = entry.as_ref().map_or(Kind::Plain, |e| e.kind);
    let (version, version_note) = version(tree, [folder, &installer.root]);
    let mut notes = vec![format!(
        "found {} Python {version}{}",
        kind.found(),
        installer.shown()
    )];
    notes.extend(version_note);
    notes.extend(entry.as_ref().and_then(|e| e.note.clone()));

    let mut d = Dockerfile::from(&Image::new(PYTHON, version, "-slim"));
    d.line(SETTINGS);
    installer.set_up(tree, &mut d);
    d.go_to("");
    let mut files = BTreeMap::new();
    installer.install(tree, &mut d, &mut files, &mut notes);
    if let Some(server) = entry.as_ref().and_then(|e| e.server()) {
        d.line(server);
    }
    if !installer.inner.is_empty() {
        d.go_to(&installer.inner);
    }
    let has_src = tree.is_dir(&join(folder, "src"));
    d.python_path(&installer.inner, has_src);
    if !hints.build_command.is_empty() {
        d.script(r#""$@""#, &hints.build_command);
    } else if entry.as_ref().is_some_and(|e| e.collects_static) {
        d.line(COLLECT_STATIC);
    }
    d.line("USER 1000:1000").cmd(&start.words());
    let written = entry.as_ref().and_then(|e| e.port);
    let port = hints.port.or_else(|| start.port()).or(written);
    let port = port.unwrap_or(PORT);
    let shown = entry.map_or_else(|| start.shown(), |e| e.shown());
    notes.push(note(&shown, port));
    Ok(Recipe {
        dockerfile: d.finish(),
        files,
        folder: installer.root.clone(),
        port,
        notes,
    })
}

#[cfg(test)]
mod tests;
