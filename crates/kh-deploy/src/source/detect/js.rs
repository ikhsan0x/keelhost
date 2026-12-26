//! JavaScript and TypeScript projects: Node, Bun, and the front ends that
//! only make files (ADR-0032).
//!
//! Everything is one stage: installed packages and the built app stay in the
//! image that runs. A second stage would make it smaller, but the first one
//! would be an image without a name, which the cleanup after a deploy
//! removes, and with it what the next build could have used again.

mod framework;
mod manager;
mod manifest;
mod recipe;
mod runtime;
mod start;
mod workspace;

use std::collections::BTreeMap;

use kh_core::source::BuildHints;

use self::framework::{Framework, Output};
use self::manager::{Kind, Manager};
use self::manifest::Manifest;
use self::runtime::Runtime;
use super::Recipe;
use super::start::Start;
use crate::source::tree::{Tree, join};

/// Where the built pages are looked for when the framework's own folder has
/// none.
const USUAL_FOLDERS: [&str; 4] = ["dist", "build", "out", "dist/*/browser"];

/// A folder, seen from where the dependencies are installed, and what runs
/// there.
type Step = (String, Vec<String>);

/// How the container answers requests.
#[derive(Debug)]
enum Serve {
    Start(Start),
    Files {
        folders: Vec<String>,
        one_page: bool,
    },
}

/// A project as its files describe it.
#[derive(Debug)]
struct Project {
    /// The app's own manifest.
    manifest: Manifest,
    /// Folder of the repository in which the dependencies are installed:
    /// the app's own, or that of the workspace it is part of.
    root: String,
    /// The app's folder in there; empty if they are the same.
    inner: String,
    /// All manifests of the workspace by folder, the root's under "".
    members: BTreeMap<String, Manifest>,
    manager: Manager,
    framework: Option<Framework>,
}

pub(crate) fn detect(
    tree: Tree<'_>,
    hints: &BuildHints,
    web_image: &str,
) -> Result<Option<Recipe>, String> {
    let folder = hints.folder.as_str();
    let Some(manifest) = Manifest::read(tree, folder)? else {
        return Ok(None);
    };
    let project = Project::read(tree, folder, manifest)?;
    let Some(serve) = project.serve(tree, hints)? else {
        return Ok(None);
    };
    project.recipe(tree, hints, &serve, web_image).map(Some)
}

/// Whether a command names one of these programs.
fn mentions(command: &str, programs: &[&str]) -> bool {
    command
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .any(|word| programs.contains(&word))
}

impl Project {
    fn read(tree: Tree<'_>, folder: &str, manifest: Manifest) -> Result<Self, String> {
        let root = workspace::install_root(tree, folder)?;
        let inner = folder
            .strip_prefix(root.as_str())
            .unwrap_or(folder)
            .trim_start_matches('/')
            .to_owned();
        let members = match workspace::is_workspace(tree, &root)? {
            true => workspace::members(tree, &root)?,
            false => BTreeMap::from([(String::new(), manifest.clone())]),
        };
        let top = members.get("").unwrap_or(&manifest);
        let manager = Manager::detect(tree, &root, top);
        Ok(Self {
            framework: Framework::detect(tree, folder, &manifest),
            manager,
            manifest,
            root,
            inner,
            members,
        })
    }

    fn top(&self) -> &Manifest {
        self.members.get("").unwrap_or(&self.manifest)
    }

    /// `None` if the folder is a plain site that happens to have a manifest.
    fn serve(&self, tree: Tree<'_>, hints: &BuildHints) -> Result<Option<Serve>, String> {
        if !hints.start_command.is_empty() {
            let start = Start::Program(hints.start_command.clone());
            return Ok(Some(Serve::Start(start)));
        }
        let folder = &hints.folder;
        let framework = self.framework.as_ref();
        let start = start::find(tree, folder, &self.manifest, &self.manager, framework);
        if let Some(start) = start {
            return Ok(Some(Serve::Start(start)));
        }
        let builds = self.manifest.script("build").is_some() || !hints.build_command.is_empty();
        let (own, one_page) = match framework.map(|f| &f.output) {
            Some(Output::Files { folders, one_page }) => (*folders, *one_page),
            Some(Output::Nothing(why)) => return Err((*why).to_owned()),
            _ if self.inner.is_empty() && self.members.len() > 1 => {
                return Err(workspace::which_app(&self.members));
            }
            _ if builds => (&[][..], true),
            _ if tree.is_file(&join(folder, "index.html")) => return Ok(None),
            _ => {
                return Err(
                    "Keelhost cannot tell how to start this app: add a start script to \
                            package.json, or enter a start command in the app's settings"
                        .into(),
                );
            }
        };
        let named = framework.and_then(|f| f.folder.as_deref());
        let mut folders: Vec<String> = Vec::new();
        for f in named
            .into_iter()
            .chain(own.iter().copied())
            .chain(USUAL_FOLDERS)
        {
            if !folders.iter().any(|have| have == f) {
                folders.push(f.to_owned());
            }
        }
        Ok(Some(Serve::Files { folders, one_page }))
    }

    /// The build steps, each with the folder it runs in.
    fn build(&self, tree: Tree<'_>, hints: &BuildHints) -> Result<Vec<Step>, String> {
        let owned = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect();
        let here = |words: Vec<String>| (self.inner.clone(), words);
        if !hints.build_command.is_empty() {
            return Ok(vec![here(hints.build_command.clone())]);
        }
        let own = self.manifest.script("build").is_some();
        let mut steps = Vec::new();
        for folder in workspace::built_first(&self.members, &self.inner, &self.manifest)? {
            steps.push((folder, self.manager.run("build")));
        }
        let turbo = !self.inner.is_empty()
            && self.top().has("turbo")
            && tree.is_file(&join(&self.root, "turbo.json"));
        if turbo && (own || !steps.is_empty()) {
            // It knows what the app uses, and in which order to build that.
            let all = if own { "" } else { "..." };
            let filter = format!("--filter=./{}{all}", self.inner);
            let words = owned(&["turbo", "run", "build", &filter]);
            steps = vec![(String::new(), words)];
        } else if own {
            steps.push(here(self.manager.run("build")));
        }
        if let Some(framework) = self.framework.as_ref().filter(|_| !own) {
            steps.push(here(match self.manager.plug_and_play {
                true => owned(&[&["yarn"], framework.build].concat()),
                false => owned(framework.build),
            }));
        }
        Ok(steps)
    }

    /// Node, Bun or both, by who runs what.
    fn runtime(&self, tree: Tree<'_>, folder: &str, commands: &str) -> (Runtime, Option<String>) {
        const NODE_TOOLS: &[&str] = &[
            "node", "npm", "npx", "pnpm", "yarn", "tsx", "ts-node", "nodemon", "pm2",
        ];
        let by_bun = self.manager.kind == Kind::Bun;
        let needs_bun = by_bun || mentions(commands, &["bun", "bunx"]);
        let needs_node = !by_bun || self.framework.is_some() || mentions(commands, NODE_TOOLS);
        let bun = match by_bun {
            true => self.manager.version,
            false => Some(super::version::Version::line(1)),
        };
        let (node, note) =
            runtime::node_version(tree, [folder, &self.root], [&self.manifest, self.top()]);
        let runtime = Runtime {
            node: needs_node.then_some(node),
            bun: bun.filter(|_| needs_bun),
        };
        (runtime, note.filter(|_| needs_node))
    }

    /// Everything that will run, as text to look for programs in.
    fn commands(&self, serve: &Serve, build: &[Step]) -> String {
        let names = ["prebuild", "build", "postbuild", "postinstall", "prestart"];
        let mut out: Vec<&str> = names
            .iter()
            .filter_map(|n| self.manifest.script(n))
            .collect();
        out.extend(
            build
                .iter()
                .flat_map(|(_, words)| words)
                .map(String::as_str),
        );
        let start = match serve {
            Serve::Start(start) => start.shown(),
            Serve::Files { .. } => String::new(),
        };
        out.push(&start);
        out.join(" ")
    }

    fn found(&self, runtime: Runtime) -> String {
        let what = match &self.framework {
            Some(f) => format!("found {} with ", f.name),
            None => "found an app for ".to_owned(),
        };
        let manager = match (self.manager.kind, self.manager.version) {
            (Kind::Bun, _) => String::new(),
            (_, Some(v)) => format!(", {} {v}", self.manager.name()),
            (_, None) => format!(", {}", self.manager.name()),
        };
        format!("{what}{}{manager}", runtime.shown())
    }
}

#[cfg(test)]
mod tests;
