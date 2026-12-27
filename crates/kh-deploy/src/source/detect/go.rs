//! Go modules (ADR-0032).
//!
//! The toolchain stays in the image: a second stage for the program alone
//! would cost the downloaded modules after every deploy, as with
//! JavaScript. What it compiled of the standard library stays too, which
//! takes half a minute of every build otherwise.

use std::collections::BTreeMap;

use kh_core::source::{BuildHints, check_repo_path};

use super::dockerfile::{Dockerfile, Image};
use super::start::{Start, note};
use super::version::Version;
use super::{DEPS, Recipe};
use crate::source::tree::{Tree, join};

const GO: &str = "docker.io/library/golang";
/// The newest release line. It builds modules that ask for an older one.
const NEWEST: Version = Version::pair(1, 27);
const PORT: u16 = 8080;

/// Modules that do nothing without a C compiler.
const NEEDS_C: [&str; 6] = [
    "github.com/mattn/go-sqlite3",
    "github.com/confluentinc/confluent-kafka-go",
    "github.com/h2non/bimg",
    "github.com/davidbyttow/govips",
    "github.com/chai2010/webp",
    "github.com/marcboeker/go-duckdb",
];

const SETTINGS: &str = "ENV HOME=/tmp ZONEINFO=/usr/local/go/lib/time/zoneinfo.zip GOFLAGS=-p=1";
/// One flag that differs would make Go compile it all again. The compiler
/// takes more than the 1 GiB of a build for a few packages, such as the one
/// Gin uses for JSON, unless it is told to clean up from 600 MiB on.
const STANDARD: &str = "RUN GOMEMLIMIT=600MiB go build -trimpath net/http";
const DOWNLOAD: &str = "RUN go mod download";
/// Compiles the packages the app names in `go.mod`, as far as they are at
/// the top of their module.
const DEPENDENCIES: &str = "RUN for m in $(go list -m -f '{{if not (or .Main .Indirect)}}{{.Path}}{{end}}' all); do \
     GOMEMLIMIT=600MiB go build -trimpath \"$m\" 2>/dev/null || true; done";
/// The program, by the name `app` on the search path.
const BUILD: &str =
    r#"GOMEMLIMIT=600MiB go build -trimpath -ldflags="-s -w" -o /usr/local/bin/app "$1""#;
const PROGRAM: &str = "app";

/// The module an app is in.
struct Module {
    /// Its folder in the repository.
    folder: String,
    /// The folder that goes into the image: its own, or one further up if
    /// it uses modules next to it.
    root: String,
    /// `go.mod`.
    text: String,
    /// Whether other modules of the repository are part of the build.
    local: bool,
}

pub(crate) fn detect(tree: Tree<'_>, hints: &BuildHints) -> Result<Option<Recipe>, String> {
    let Some(module) = Module::find(tree, &hints.folder) else {
        return Ok(None);
    };
    module.recipe(tree, hints).map(Some)
}

impl Module {
    /// The folder's own module, or the one further up if the folder is a
    /// program of it.
    fn find(tree: Tree<'_>, folder: &str) -> Option<Self> {
        let is_module = |f: &str| tree.is_file(&join(f, "go.mod"));
        let own = match is_module(folder) {
            true => folder.to_owned(),
            false if is_program(tree, folder) => above(folder).find(|f| is_module(f))?.to_owned(),
            false => return None,
        };
        let text = tree.small(&join(&own, "go.mod"))?;
        let workspace = std::iter::once(own.as_str())
            .chain(above(&own))
            .find(|f| tree.is_file(&join(f, "go.work")));
        let neighbours: Vec<&str> = text.lines().filter_map(local_module).collect();
        let root = match workspace {
            Some(f) => f.to_owned(),
            None if neighbours.iter().any(|path| path.starts_with("..")) => String::new(),
            None => own.clone(),
        };
        Some(Self {
            local: workspace.is_some() || !neighbours.is_empty(),
            folder: own,
            root,
            text,
        })
    }

    /// The version to build with: the newest, or the one `go.mod` asks for
    /// if that is newer still.
    fn version(&self) -> Version {
        let asked = self.text.lines().filter_map(|line| {
            let line = line.trim();
            let version = line
                .strip_prefix("go ")
                .or_else(|| line.strip_prefix("toolchain go"))?;
            Version::parse(version.split_whitespace().next()?).map(Version::to_pair)
        });
        asked.fold(NEWEST, |a, b| if b > a { b } else { a })
    }

    fn name(&self) -> &str {
        let line = self.text.lines().find_map(|l| l.strip_prefix("module "));
        let path = line.unwrap_or_default().trim().trim_matches('"');
        let is_version = |s: &&str| {
            s.strip_prefix('v')
                .is_some_and(|n| n.parse::<u32>().is_ok())
        };
        path.rsplit('/').find(|s| !is_version(s)).unwrap_or(path)
    }

    /// Folder of the program in the module: the one the owner chose, the
    /// top one, or the only one that fits in `cmd` or below the top.
    fn program(&self, tree: Tree<'_>, chosen: &str) -> Result<String, String> {
        if chosen != self.folder {
            let inner = chosen.strip_prefix(&self.folder).unwrap_or(chosen);
            return Ok(inner.trim_start_matches('/').to_owned());
        }
        if is_program(tree, &self.folder) {
            return Ok(String::new());
        }
        let below = |f: &str| -> Vec<String> {
            let folders = tree.list(&join(&self.folder, f)).into_iter();
            folders
                .filter(|(name, is_dir)| *is_dir && !name.starts_with(['.', '_']))
                .map(|(name, _)| join(f, &name))
                .filter(|f| check_repo_path(f).is_ok())
                .filter(|f| is_program(tree, &join(&self.folder, f)))
                .collect()
        };
        let mut found = below("cmd");
        if found.is_empty() {
            found = below("");
        }
        let last = |f: &str| f.rsplit('/').next().unwrap_or(f).to_owned();
        let usual = [self.name(), "server", "api", "web", "app"];
        let best = usual
            .iter()
            .find_map(|name| found.iter().find(|f| last(f) == *name));
        match (&found[..], best) {
            ([only], _) => Ok(only.clone()),
            ([], _) => Err("this Go module has no main package to start".into()),
            (_, Some(best)) => Ok(best.clone()),
            (several, None) => Err(format!(
                "this Go module has several programs; enter the folder of the one to deploy in \
                 the app's settings (found: {})",
                several
                    .iter()
                    .take(6)
                    .map(|f| join(&self.folder, f))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// The files that say which modules to download.
    fn module_files(&self, tree: Tree<'_>) -> BTreeMap<String, Vec<u8>> {
        const NAMES: [&str; 4] = ["go.mod", "go.sum", "go.work", "go.work.sum"];
        let mut out = BTreeMap::new();
        let mut take = |path: &str| {
            if let Ok(bytes) = tree.bytes(&join(&self.root, path), 16 << 20) {
                out.insert(format!("{DEPS}/{path}"), bytes);
            }
        };
        if self.local {
            let below = tree.files_below(&self.root, |name| NAMES.contains(&name));
            below.iter().for_each(|path| take(path));
        } else {
            NAMES.iter().for_each(|name| take(name));
        }
        out
    }

    /// Downloads the modules and brings in the app, in the order that lets
    /// Docker keep them for as long as `go.mod` stays the same. Returns the
    /// files for that.
    fn bring_in(
        &self,
        tree: Tree<'_>,
        inner: &str,
        d: &mut Dockerfile,
    ) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        let vendored = tree.is_file(&join(&self.folder, "vendor/modules.txt"));
        if !vendored {
            files = self.module_files(tree);
            d.line("COPY deps/ ./");
            if !inner.is_empty() {
                d.go_to(inner);
            }
            d.line(DOWNLOAD).line(DEPENDENCIES);
            if !inner.is_empty() {
                d.go_to("");
            }
        }
        d.line("COPY app/ ./");
        if !inner.is_empty() {
            d.go_to(inner);
        }
        files
    }

    fn recipe(&self, tree: Tree<'_>, hints: &BuildHints) -> Result<Recipe, String> {
        let needs_c = NEEDS_C.iter().find(|name| self.text.contains(**name));
        let version = self.version();
        let image = Image::new(GO, version, if needs_c.is_some() { "" } else { "-alpine" });
        let mut notes = vec![format!("found an app for Go {version}")];
        if let Some(name) = needs_c {
            notes.push(format!("it is built with a C compiler, because of {name}"));
        }
        let inner = self
            .folder
            .strip_prefix(self.root.as_str())
            .unwrap_or(&self.folder)
            .trim_start_matches('/');

        let mut d = Dockerfile::from(&image);
        d.line(SETTINGS).line(STANDARD).go_to("");
        let files = self.bring_in(tree, inner, &mut d);
        if hints.build_command.is_empty() {
            let program = self.program(tree, &hints.folder)?;
            d.script(BUILD, &[format!("./{program}")]);
        } else if hints.start_command.is_empty() {
            return Err(
                "with a build command of your own, Keelhost does not know what it makes; \
                        enter a start command as well"
                    .into(),
            );
        } else {
            d.script(r#""$@""#, &hints.build_command);
        }
        let start = match hints.start_command.is_empty() {
            true => Start::program(&[PROGRAM]),
            false => Start::Program(hints.start_command.clone()),
        };
        d.line("USER 1000:1000").cmd(&start.words());
        let port = hints.port.or_else(|| start.port());
        let port = port
            .or_else(|| self.written_port(tree, hints))
            .unwrap_or(PORT);
        notes.push(note(&start.shown(), port));
        Ok(Recipe {
            dockerfile: d.finish(),
            files,
            folder: self.root.clone(),
            port,
            notes,
        })
    }

    /// The only port that the program itself names, as in
    /// `ListenAndServe(":3000", …)`, unless it reads `PORT`.
    fn written_port(&self, tree: Tree<'_>, hints: &BuildHints) -> Option<u16> {
        let program = self.program(tree, &hints.folder).ok()?;
        let mut ports = Vec::new();
        for text in sources(tree, &join(&self.folder, &program)) {
            if text.contains("PORT") {
                return None;
            }
            for start in ["\":", "\"0.0.0.0:"] {
                ports.extend(text.split(start).skip(1).filter_map(|rest| {
                    let number = rest.split_once('"')?.0;
                    number.parse::<u16>().ok().filter(|p| *p != 0)
                }));
            }
        }
        ports.dedup();
        match ports[..] {
            [only] => Some(only),
            _ => None,
        }
    }
}

/// The folders above one, nearest first; the last is the top one.
fn above(folder: &str) -> impl Iterator<Item = &str> {
    let up = |f: &str| f.rsplit_once('/').map_or("", |(parent, _)| parent).len();
    let mut rest = Some(folder).filter(|f| !f.is_empty());
    std::iter::from_fn(move || {
        let now = rest?;
        let parent = &now[..up(now)];
        rest = Some(parent).filter(|p| !p.is_empty());
        Some(parent)
    })
}

/// The Go files of one folder, without tests.
fn sources(tree: Tree<'_>, folder: &str) -> impl Iterator<Item = String> {
    const MAX_FILES: usize = 200;
    let files = tree
        .list(folder)
        .into_iter()
        .filter(|(name, is_dir)| !is_dir && name.ends_with(".go") && !name.ends_with("_test.go"));
    files
        .take(MAX_FILES)
        .filter_map(move |(name, _)| tree.small(&join(folder, &name)))
}

/// Whether a folder holds a program. A file that is left out of the build
/// (`//go:build ignore`) is often one, next to a library.
fn is_program(tree: Tree<'_>, folder: &str) -> bool {
    sources(tree, folder).any(|text| {
        let mut lines = text.lines().map(str::trim_end);
        let named = lines.find(|l| l.starts_with("package ") || *l == "//go:build ignore");
        named.is_some_and(|l| l.split_whitespace().take(2).eq(["package", "main"]))
    })
}

/// The folder in `replace example.com/x => ../x`.
fn local_module(line: &str) -> Option<&str> {
    let to = line.split_once("=>")?.1.split_whitespace().next()?;
    let to = to.trim_matches('"');
    (to.starts_with("./") || to.starts_with("../")).then_some(to)
}

#[cfg(test)]
mod tests;
