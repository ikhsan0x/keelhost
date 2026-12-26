//! Node and Bun: which of them a project needs, and in which version.

use super::manifest::Manifest;
use crate::source::detect::dockerfile::{Dockerfile, Image};
use crate::source::detect::version::{Version, choose};
use crate::source::tree::{Tree, join};

const NODE: &str = "docker.io/library/node";
const BUN: &str = "docker.io/oven/bun";

/// Release lines of Node in the order they are preferred for a range: the
/// supported ones, newest first, then those that are not supported any more.
/// The first is what a project without a version gets.
const NODE_LINES: [u32; 11] = [26, 24, 22, 20, 18, 16, 14, 25, 23, 21, 19];

/// `lts/jod` in a `.nvmrc`.
const NODE_NAMES: [(&str, u32); 7] = [
    ("lithium", 26),
    ("krypton", 24),
    ("jod", 22),
    ("iron", 20),
    ("hydrogen", 18),
    ("gallium", 16),
    ("fermium", 14),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Runtime {
    pub(crate) node: Option<Version>,
    pub(crate) bun: Option<Version>,
}

impl Runtime {
    /// The image that has it. With both, Node's: build tools expect a real
    /// Node, and Bun is a single file that can be added.
    pub(crate) fn start(&self) -> Dockerfile {
        let bun = |v| Image::new(BUN, v, "-slim");
        match (self.node, self.bun) {
            (None, Some(v)) => Dockerfile::from(&bun(v)),
            (node, extra) => {
                let node = node.unwrap_or(Version::line(NODE_LINES[0]));
                let mut d = Dockerfile::from(&Image::new(NODE, node, "-slim"));
                if let Some(v) = extra {
                    d.program_from_image(&bun(v), "/usr/local/bin/bun")
                        .line("RUN ln -s bun /usr/local/bin/bunx");
                }
                d
            }
        }
    }

    /// `Node.js 26 and Bun 1`.
    pub(crate) fn shown(&self) -> String {
        let node = self.node.map(|v| format!("Node.js {v}"));
        let bun = self.bun.map(|v| format!("Bun {v}"));
        let both: Vec<String> = node.into_iter().chain(bun).collect();
        both.join(" and ")
    }
}

/// The Node version a project asks for, and a note if none fits. What its
/// developers use comes before the range that `package.json` allows.
pub(crate) fn node_version(
    tree: Tree<'_>,
    folders: [&str; 2],
    manifests: [&Manifest; 2],
) -> (Version, Option<String>) {
    let file = |name: &str| {
        let texts = folders.iter().filter_map(|f| tree.small(&join(f, name)));
        texts.map(|t| first_line(&t)).find(|t| !t.is_empty())
    };
    let field = |path: &[&str]| {
        let mut texts = manifests.iter().filter_map(|m| m.text(path));
        texts.next().map(str::to_owned)
    };
    let asked = file(".node-version")
        .or_else(|| file(".nvmrc"))
        .or_else(|| tool_version(tree, folders))
        .or_else(|| field(&["volta", "node"]))
        .or_else(|| field(&["devEngines", "runtime", "version"]))
        .or_else(|| field(&["engines", "node"]));
    let usual = Version::line(NODE_LINES[0]);
    let Some(asked) = asked else {
        return (usual, None);
    };
    match by_name(&asked).or_else(|| choose(&asked, NODE_LINES)) {
        Some(v) => (v, None),
        None => (
            usual,
            Some(format!(
                "Keelhost does not understand the Node.js version {asked:?} and uses {usual}"
            )),
        ),
    }
}

/// The first line that is not a comment.
fn first_line(text: &str) -> String {
    let mut lines = text.lines().map(str::trim);
    lines
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or_default()
        .to_owned()
}

/// `nodejs 22.11.0` in `.tool-versions`, `node = "22"` in `mise.toml`.
fn tool_version(tree: Tree<'_>, folders: [&str; 2]) -> Option<String> {
    let files = [".tool-versions", "mise.toml", ".mise.toml"];
    let mut texts = folders
        .iter()
        .flat_map(|f| files.iter().filter_map(|n| tree.small(&join(f, n))));
    texts.find_map(|text| {
        text.lines().find_map(|line| {
            let (name, version) = line.trim().split_once([' ', '='])?;
            let version = version.trim_matches([' ', '=', '"', '\'']);
            matches!(name.trim_matches('"'), "node" | "nodejs").then(|| version.to_owned())
        })
    })
}

fn by_name(asked: &str) -> Option<Version> {
    let asked = asked.to_ascii_lowercase();
    let name = asked.strip_prefix("lts/").unwrap_or(&asked);
    if matches!(name, "*" | "lts" | "node" | "stable" | "latest" | "current") {
        return Some(Version::line(NODE_LINES[0]));
    }
    let known = NODE_NAMES.iter().find(|(n, _)| *n == name)?;
    Some(Version::line(known.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn version(files: &[(&str, &str)], manifest: Value) -> (String, bool) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("web")).unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let (own, top) = (Manifest::of(manifest), Manifest::of(json!({})));
        let tree = Tree::new(dir.path());
        let (v, note) = node_version(tree, ["web", ""], [&own, &top]);
        (v.to_string(), note.is_some())
    }

    #[test]
    fn where_a_node_version_is_written() {
        let engines = json!({"engines": {"node": ">=18 <23"}});
        for (files, want) in [
            (&[][..], "22"),
            (&[(".nvmrc", "# ours\nv24.1.0\n")], "24.1.0"),
            (&[(".nvmrc", "lts/krypton")], "24"),
            (&[(".nvmrc", "lts/*")], "26"),
            (&[(".node-version", "20"), (".nvmrc", "18")], "20"),
            (&[(".nvmrc", "18"), ("web/.nvmrc", "24")], "24"),
            (
                &[(".tool-versions", "ruby 3.4\nnodejs 22.11.0\n")],
                "22.11.0",
            ),
            (&[("mise.toml", "[tools]\nnode = \"24\"\n")], "24"),
        ] {
            assert_eq!(
                version(files, engines.clone()),
                (want.to_owned(), false),
                "{files:?}"
            );
        }
        assert_eq!(version(&[], json!({})), ("26".to_owned(), false));
        // Said, not silently replaced.
        for odd in ["system", "$NODE", "22\u{0}"] {
            assert_eq!(
                version(&[(".nvmrc", odd)], json!({})),
                ("26".to_owned(), true)
            );
        }
    }

    #[test]
    fn images() {
        let v = |n| Some(Version::line(n));
        let text = |node, bun| Runtime { node, bun }.start().finish();
        assert_eq!(
            text(None, v(1)),
            "FROM docker.io/oven/bun:1-slim\n",
            "Bun alone needs no Node"
        );
        assert_eq!(text(v(24), None), "FROM docker.io/library/node:24-slim\n");
        let both = text(v(26), v(1));
        assert!(both.starts_with("FROM docker.io/library/node:26-slim\n"));
        assert!(both.contains("COPY --from=docker.io/oven/bun:1-slim /usr/local/bin/bun "));
        let both = Runtime {
            node: v(26),
            bun: v(1),
        };
        assert_eq!(both.shown(), "Node.js 26 and Bun 1");
    }
}
