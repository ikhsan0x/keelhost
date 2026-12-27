//! Works out how to build a repository that does not say it with a
//! Dockerfile (ADR-0032).
//!
//! Only files are read here; nothing of the repository runs before the
//! build does, in its container. The result is a [`Recipe`]: a Dockerfile,
//! the few files the dependencies are installed from, and what to tell the
//! owner. Order: the folder's own Dockerfile, Go, Python, JavaScript, plain
//! files.

mod dockerfile;
mod go;
mod js;
mod python;
mod settings;
mod start;
mod version;

use std::collections::BTreeMap;

use kh_core::source::BuildHints;

use super::lint;
use super::package::read_in_tree;
use super::tree::{Tree, join};

/// Where the parts of a generated context are. The repository is a folder
/// in it, so no file of its can take the place of another part.
pub(crate) const DOCKERFILE: &str = "Dockerfile";
pub(crate) const APP: &str = "app";
/// What the dependencies are installed from. It changes less often than the
/// app, so Docker can keep the installed ones from the build before.
const DEPS: &str = "deps";
const CADDYFILE: &str = "Caddyfile";

/// Port of an app whose Dockerfile names none.
const DEFAULT_PORT: u16 = 8080;

/// How to build an app that has no Dockerfile.
#[derive(Debug)]
pub(crate) struct Recipe {
    pub(crate) dockerfile: String,
    /// Other generated files of the context, by path.
    pub(crate) files: BTreeMap<String, Vec<u8>>,
    /// The folder of the repository that goes in as [`APP`].
    pub(crate) folder: String,
    pub(crate) port: u16,
    /// For the top of the build log.
    pub(crate) notes: Vec<String>,
}

/// What a folder turned out to be.
#[derive(Debug)]
pub(crate) enum Found {
    /// It has a Dockerfile, which was checked.
    Dockerfile {
        port: u16,
        notes: Vec<String>,
    },
    /// Web pages that need no build.
    Files {
        port: u16,
        notes: Vec<String>,
    },
    Recipe(Box<Recipe>),
}

/// Looks at the folder the owner chose, or the top one. `web_image` is the
/// Caddy image that serves files.
pub(crate) fn detect(tree: Tree<'_>, hints: &BuildHints, web_image: &str) -> Result<Found, String> {
    hints.validate().map_err(|e| e.to_string())?;
    let folder = hints.folder.as_str();
    if !tree.is_dir(folder) {
        return Err(format!("the repository has no folder {folder}"));
    }
    let path = join(folder, DOCKERFILE);
    if tree.is_file(&path) {
        return own_dockerfile(&read_in_tree(tree, &path)?, hints);
    }
    if let Some(recipe) = go::detect(tree, hints)? {
        return Ok(Found::Recipe(Box::new(recipe)));
    }
    if let Some(recipe) = python::detect(tree, hints)? {
        return Ok(Found::Recipe(Box::new(recipe)));
    }
    if let Some(recipe) = js::detect(tree, hints, web_image)? {
        return Ok(Found::Recipe(Box::new(recipe)));
    }
    if tree.is_file(&join(folder, "index.html")) {
        return Ok(Found::Files {
            port: kh_core::Source::STATIC_SITE_PORT,
            notes: vec!["found web pages that need no build; serving them as they are".into()],
        });
    }
    Err(nothing_found(tree, folder))
}

fn own_dockerfile(text: &str, hints: &BuildHints) -> Result<Found, String> {
    lint::check(text)?;
    let mut notes = vec!["using the repository's Dockerfile".to_owned()];
    if !hints.build_command.is_empty() || !hints.start_command.is_empty() {
        notes.push("the build and start commands in the settings are not used with it".into());
    }
    let port = hints.port.or_else(|| lint::exposed_port(text));
    if port.is_none() {
        notes.push(format!(
            "it has no EXPOSE line, so the app has to listen on port {DEFAULT_PORT}, which is \
             also in the PORT variable"
        ));
    }
    Ok(Found::Dockerfile {
        port: port.unwrap_or(DEFAULT_PORT),
        notes,
    })
}

/// Files that give away a language Keelhost has no recipe for yet.
const OTHER_LANGUAGES: [(&str, &str); 9] = [
    ("composer.json", "PHP"),
    ("index.php", "PHP"),
    ("Gemfile", "Ruby"),
    ("Cargo.toml", "Rust"),
    ("pom.xml", "Java"),
    ("build.gradle", "Java"),
    ("build.gradle.kts", "Kotlin"),
    ("mix.exs", "Elixir"),
    ("deno.json", "Deno"),
];

fn nothing_found(tree: Tree<'_>, folder: &str) -> String {
    let other = OTHER_LANGUAGES
        .iter()
        .find(|(file, _)| tree.is_file(&join(folder, file)));
    if let Some((_, language)) = other {
        return format!(
            "this looks like a {language} project, which Keelhost cannot build by itself yet; add \
             a Dockerfile to the repository"
        );
    }
    let place = match folder {
        "" => "its top folder".to_owned(),
        f => format!("the folder {f}"),
    };
    let apps = folders_with(tree, folder, |f| {
        const FILES: [&str; 6] = [
            "Dockerfile",
            "go.mod",
            "requirements.txt",
            "pyproject.toml",
            "package.json",
            "index.html",
        ];
        FILES.iter().any(|name| tree.is_file(&join(f, name)))
    });
    let look = match apps.is_empty() {
        true => "add a Dockerfile to the repository".to_owned(),
        false => format!(
            "enter the app's folder in its settings (found: {})",
            apps.join(", ")
        ),
    };
    format!(
        "Keelhost cannot tell how to build this repository: {place} has no Dockerfile, and \
         nothing of an app for Node.js, Bun, Python or Go; {look}"
    )
}

/// The first few folders, two levels down at most, for which `is_app` holds
/// and that could be entered in the settings.
fn folders_with(tree: Tree<'_>, folder: &str, is_app: impl Fn(&str) -> bool) -> Vec<String> {
    const MAX_SHOWN: usize = 5;
    let below = |f: &str| -> Vec<String> {
        tree.list(f)
            .into_iter()
            .filter(|(name, is_dir)| *is_dir && !name.starts_with('.') && name != "node_modules")
            .map(|(name, _)| join(f, &name))
            .filter(|path| kh_core::source::check_repo_path(path).is_ok())
            .collect()
    };
    let mut out = Vec::new();
    for child in below(folder) {
        if is_app(&child) {
            out.push(child);
        } else {
            out.extend(below(&child).into_iter().filter(|f| is_app(f)));
        }
        if out.len() >= MAX_SHOWN {
            out.truncate(MAX_SHOWN);
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests;
