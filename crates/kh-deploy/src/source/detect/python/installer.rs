//! What installs a project's packages, and from which files.

use std::collections::{BTreeMap, BTreeSet};

use crate::source::detect::DEPS;
use crate::source::detect::dockerfile::Dockerfile;
use crate::source::detect::settings::has_table;
use crate::source::tree::{Tree, join};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Uv,
    Poetry,
    Pdm,
    Pipenv,
    /// pip with a list of requirements.
    Pip,
    /// Only the packages that `pyproject.toml` names.
    Project,
    /// `setup.py`, which installs the project itself.
    Setup,
    /// There is nothing to install.
    None,
}

#[derive(Debug)]
pub(super) struct Installer {
    tool: Tool,
    /// Whether every build gets the same packages.
    locked: bool,
    /// The folder with the lock file: the app's, or one further up.
    pub(super) root: String,
    /// The app's folder in there.
    pub(super) inner: String,
}

/// Makes the environment. The tools themselves stay out of it.
const ENVIRONMENT: &str = "RUN python -m venv /opt/venv";
const USE_IT: &str = "ENV VIRTUAL_ENV=/opt/venv PATH=/opt/venv/bin:$PATH";

/// Compilers, Git and the headers that database drivers ask for. The slim
/// images have none, so they are added when an install needs them.
const TOOLS: &str = "apt-get update && apt-get install -y --no-install-recommends \
     build-essential pkg-config git libpq-dev default-libmysqlclient-dev libffi-dev && \
     rm -rf /var/lib/apt/lists/*";

/// Packages that install well and then miss a library of the system.
const LIBRARIES: [(&str, &str); 2] = [
    (
        "psycopg",
        "RUN apt-get update && apt-get install -y --no-install-recommends libpq5 && \
         rm -rf /var/lib/apt/lists/*",
    ),
    (
        "opencv-python",
        "RUN apt-get update && apt-get install -y --no-install-recommends libgl1 \
         libglib2.0-0 && rm -rf /var/lib/apt/lists/*",
    ),
];

impl Installer {
    /// The first tool whose file is there. A `requirements.txt` next to a
    /// lock file is mostly an export of it.
    pub(super) fn find(tree: Tree<'_>, folder: &str) -> Option<Self> {
        let has = |name: &str| tree.is_file(&join(folder, name));
        let own = |tool, locked| {
            Some(Self {
                tool,
                locked,
                root: folder.to_owned(),
                inner: String::new(),
            })
        };
        for (file, tool) in [
            ("uv.lock", Tool::Uv),
            ("poetry.lock", Tool::Poetry),
            ("pdm.lock", Tool::Pdm),
            ("Pipfile.lock", Tool::Pipenv),
        ] {
            if has(file) {
                return own(tool, true);
            }
        }
        let project = tree.small(&join(folder, "pyproject.toml"));
        if project.is_some()
            && let Some(root) = uv_workspace(tree, folder)
        {
            let inner = folder[root.len()..].trim_start_matches('/').to_owned();
            return Some(Self {
                tool: Tool::Uv,
                locked: true,
                root,
                inner,
            });
        }
        if has("requirements.txt") {
            return own(Tool::Pip, false);
        }
        if has("Pipfile") {
            return own(Tool::Pipenv, false);
        }
        let project = project.unwrap_or_default();
        if has_table(&project, "project") {
            return own(Tool::Project, false);
        }
        if has_table(&project, "tool.poetry") {
            return own(Tool::Poetry, false);
        }
        has("setup.py").then(|| own(Tool::Setup, false)).flatten()
    }

    pub(super) fn none(folder: &str) -> Self {
        Self {
            tool: Tool::None,
            locked: true,
            root: folder.to_owned(),
            inner: String::new(),
        }
    }

    pub(super) fn shown(&self) -> &'static str {
        match self.tool {
            Tool::Uv => ", uv",
            Tool::Poetry => ", Poetry",
            Tool::Pdm => ", PDM",
            Tool::Pipenv => ", Pipenv",
            Tool::Pip | Tool::Project | Tool::Setup => ", pip",
            Tool::None => "",
        }
    }

    /// The environment, and the tool that fills it.
    pub(super) fn set_up(&self, tree: Tree<'_>, d: &mut Dockerfile) {
        d.line(match self.tool {
            Tool::Uv | Tool::Project => "RUN pip install --no-cache-dir uv",
            Tool::Poetry => "RUN pip install --no-cache-dir poetry",
            Tool::Pdm => "RUN pip install --no-cache-dir pdm",
            Tool::Pipenv => "RUN pip install --no-cache-dir pipenv",
            Tool::Pip | Tool::Setup | Tool::None => "",
        });
        d.line(ENVIRONMENT).line(USE_IT);
        d.line(match self.tool {
            Tool::Uv | Tool::Project => {
                "ENV UV_PROJECT_ENVIRONMENT=/opt/venv UV_PYTHON_DOWNLOADS=never \
                 UV_COMPILE_BYTECODE=1 UV_NO_CACHE=1 UV_NO_PROGRESS=1"
            }
            Tool::Poetry => "ENV POETRY_NO_INTERACTION=1 POETRY_CACHE_DIR=/tmp/poetry",
            Tool::Pdm => "ENV PDM_CHECK_UPDATE=false PDM_CACHE_DIR=/tmp/pdm",
            Tool::Pipenv => "ENV PIPENV_VERBOSITY=-1 PIPENV_NOSPIN=1 PIPENV_CACHE_DIR=/tmp/pipenv",
            Tool::Pip | Tool::Setup | Tool::None => "",
        });
        let named = self.named_packages(tree);
        for (package, install) in LIBRARIES {
            if named.iter().any(|n| n == package) {
                d.line(install);
            }
        }
    }

    /// Installs the packages and brings in the app, in the order that lets
    /// Docker keep an install for as long as nothing it reads changes.
    pub(super) fn install(
        &self,
        tree: Tree<'_>,
        d: &mut Dockerfile,
        files: &mut BTreeMap<String, Vec<u8>>,
        notes: &mut Vec<String>,
    ) {
        let command = self.command();
        let own = self.files(tree);
        if self.tool == Tool::None {
            d.line("COPY app/ ./");
            return;
        }
        let Some(own) = own else {
            d.line("COPY app/ ./");
            self.run(d, command);
            notes.push(
                "the packages are installed again on every deploy, because one of them is a \
                 folder of the repository"
                    .into(),
            );
            return;
        };
        for path in own {
            if let Ok(bytes) = tree.bytes(&join(&self.root, &path), 64 << 20) {
                files.insert(format!("{DEPS}/{path}"), bytes);
            }
        }
        d.line("COPY deps/ ./");
        self.run(d, command);
        d.line("COPY app/ ./");
        if self.tool == Tool::Uv && self.installs_itself(tree) {
            self.run(d, "uv sync --frozen --no-dev");
        }
        if !self.locked && self.tool != Tool::Pip {
            notes.push(
                "there is no lock file, so a deploy can get other versions than the last".into(),
            );
        }
    }

    fn command(&self) -> &'static str {
        match (self.tool, self.locked) {
            (Tool::Uv, _) => "uv sync --frozen --no-dev --no-install-workspace",
            (Tool::Poetry, _) => "poetry install --only main --no-root",
            (Tool::Pdm, _) => "pdm sync --prod --no-self",
            (Tool::Pipenv, true) => "pipenv sync",
            (Tool::Pipenv, false) => "pipenv install --skip-lock",
            (Tool::Pip, _) => "pip install --no-cache-dir -r requirements.txt",
            (Tool::Project, _) => "uv pip install -r pyproject.toml",
            (Tool::Setup, _) => "pip install --no-cache-dir .",
            (Tool::None, _) => "true",
        }
    }

    /// One step, in the app's folder if that is not the top one, and once
    /// more with compilers if it fails.
    fn run(&self, d: &mut Dockerfile, command: &'static str) {
        if !self.inner.is_empty() {
            d.go_to(&self.inner);
        }
        const CLEAN: &str = "rm -rf /tmp/poetry /tmp/pdm /tmp/pipenv";
        d.shell(&[
            "(", command, " || { ", TOOLS, " && ", command, "; }) && ", CLEAN,
        ]);
        if !self.inner.is_empty() {
            d.go_to("");
        }
    }

    /// The files the tool reads, from the folder of the lock file. `None`
    /// if it needs more of the repository than that.
    fn files(&self, tree: Tree<'_>) -> Option<Vec<String>> {
        let owned = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        let project = |more: &[&str]| -> Option<Vec<String>> {
            let text = tree.small(&join(&self.root, "pyproject.toml"));
            // `lib = { path = "../lib" }`
            let local = text.unwrap_or_default().lines().any(|l| {
                let (_, table) = l.split_once('{').unwrap_or_default();
                table.contains("path") && table.contains('=')
            });
            (!local).then(|| owned(&[&["pyproject.toml"], more].concat()))
        };
        match self.tool {
            Tool::Uv => {
                let mut files = project(&["uv.lock", "uv.toml"])?;
                let members = tree.files_below(&self.root, |name| name == "pyproject.toml");
                files.extend(members.into_iter().filter(|m| m.contains('/')));
                Some(files)
            }
            Tool::Poetry => project(&["poetry.lock", "poetry.toml"]),
            Tool::Pdm => project(&["pdm.lock", "pdm.toml"]),
            Tool::Project => project(&["uv.toml"]),
            Tool::Pipenv => Some(owned(&["Pipfile", "Pipfile.lock"])),
            Tool::Pip => requirement_files(tree, &self.root),
            Tool::Setup => None,
            Tool::None => Some(Vec::new()),
        }
    }

    /// Whether `uv sync` has something to do once the app is there: the
    /// project is a package itself, or uses others of its workspace.
    fn installs_itself(&self, tree: Tree<'_>) -> bool {
        let text = |folder: &str| {
            let path = join(&join(&self.root, folder), "pyproject.toml");
            tree.small(&path).unwrap_or_default()
        };
        has_table(&text(&self.inner), "build-system")
            || has_table(&text(""), "tool.uv.workspace")
            || has_table(&text(&self.inner), "tool.uv.sources")
    }

    /// The packages a project names itself, as far as they are written one
    /// to a line.
    fn named_packages(&self, tree: Tree<'_>) -> Vec<String> {
        let mut paths: Vec<String> = ["pyproject.toml", "Pipfile"].map(str::to_owned).to_vec();
        paths.extend(requirement_files(tree, &self.root).unwrap_or_default());
        paths.push(join(&self.inner, "pyproject.toml"));
        let texts = paths
            .iter()
            .filter_map(|p| tree.small(&join(&self.root, p)));
        texts
            .flat_map(|t| t.lines().map(package).collect::<Vec<_>>())
            .collect()
    }
}

/// The name in `psycopg>=3`, `"psycopg>=3",` or `psycopg = "^3"`. One with
/// extras, such as `psycopg[binary]`, keeps its bracket and is another.
fn package(line: &str) -> String {
    let line = line.trim().trim_start_matches(['"', '\'']);
    let end = line.find(|c: char| !(c.is_ascii_alphanumeric() || "-_.[".contains(c)));
    line[..end.unwrap_or(line.len())]
        .to_ascii_lowercase()
        .replace('_', "-")
}

/// The folder above with a `uv.lock`, if it is that of a workspace.
fn uv_workspace(tree: Tree<'_>, folder: &str) -> Option<String> {
    let mut at = folder;
    while !at.is_empty() {
        at = at.rsplit_once('/').map_or("", |(parent, _)| parent);
        if tree.is_file(&join(at, "uv.lock")) {
            let text = tree.small(&join(at, "pyproject.toml"))?;
            return has_table(&text, "tool.uv.workspace").then(|| at.to_owned());
        }
    }
    None
}

/// `requirements.txt` and the lists it includes, or `None` if it names a
/// folder of the repository or a list outside of it.
fn requirement_files(tree: Tree<'_>, folder: &str) -> Option<Vec<String>> {
    const MAX_FILES: usize = 50;
    const INCLUDES: [&str; 4] = ["-r", "--requirement", "-c", "--constraint"];
    let mut open = vec!["requirements.txt".to_owned()];
    let mut out = BTreeSet::new();
    while let Some(path) = open.pop() {
        if out.len() >= MAX_FILES || !out.insert(path.clone()) {
            continue;
        }
        let Some(text) = tree.small(&join(folder, &path)) else {
            continue;
        };
        let here = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        for line in text.lines().map(str::trim) {
            let included = INCLUDES.iter().find_map(|option| {
                let rest = line.strip_prefix(option)?;
                let rest = rest.strip_prefix('=').unwrap_or(rest);
                rest.split_whitespace().next()
            });
            if let Some(file) = included.filter(|_| !line.starts_with("--re-")) {
                open.push(inside(here, file)?);
            } else if line.starts_with("-e")
                || line.starts_with("--editable")
                || line.starts_with(['.', '/'])
                || line.contains("file:")
            {
                return None;
            }
        }
    }
    Some(out.into_iter().collect())
}

/// `file` as seen from `folder`, unless it leads out of the repository.
fn inside(folder: &str, file: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    for part in file.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    (!file.starts_with('/') && !file.contains("://")).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests;
