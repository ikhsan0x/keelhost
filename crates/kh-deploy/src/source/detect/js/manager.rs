//! Which package manager installs the dependencies, and how.

use super::manifest::Manifest;
use crate::source::detect::dockerfile::Dockerfile;
use crate::source::detect::version::{Version, choose};
use crate::source::tree::{Tree, join};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Npm,
    Pnpm,
    /// Yarn 1.
    Yarn,
    /// Yarn 2 and later.
    Berry,
    Bun,
}

#[derive(Debug, Clone)]
pub(crate) struct Manager {
    pub(crate) kind: Kind,
    /// The version to use; npm comes with Node.
    pub(crate) version: Option<Version>,
    /// Whether its lock file is there, so that every build gets the same.
    pub(crate) locked: bool,
    /// Yarn without `node_modules`: programs only run through it.
    pub(crate) plug_and_play: bool,
    /// The repository brings its own Yarn.
    own_release: bool,
}

/// Lock files, in the order that decides when there are several.
const LOCK_FILES: [(&str, Kind); 7] = [
    ("pnpm-lock.yaml", Kind::Pnpm),
    ("bun.lock", Kind::Bun),
    ("bun.lockb", Kind::Bun),
    ("yarn.lock", Kind::Yarn),
    ("package-lock.json", Kind::Npm),
    ("npm-shrinkwrap.json", Kind::Npm),
    ("pnpm-workspace.yaml", Kind::Pnpm),
];

/// Files next to the lock file that change what an install does.
const SETTINGS: [&str; 7] = [
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    ".pnpmfile.cjs",
    ".pnpmfile.mjs",
    "bunfig.toml",
    "pnpm-workspace.yaml",
];

/// Folders that an install reads: patches, and Yarn itself.
pub(crate) const FOLDERS: [&str; 4] = [
    "patches",
    ".yarn/patches",
    ".yarn/plugins",
    ".yarn/releases",
];

/// The files besides `package.json` that an install reads.
pub(crate) fn install_files() -> impl Iterator<Item = &'static str> {
    let locks = LOCK_FILES.iter().map(|(name, _)| *name);
    let settings = SETTINGS.into_iter();
    locks.chain(settings.filter(|s| *s != "pnpm-workspace.yaml"))
}

pub(crate) fn has_lock(tree: Tree<'_>, folder: &str) -> bool {
    LOCK_FILES
        .iter()
        .any(|(name, _)| tree.is_file(&join(folder, name)))
}

/// Compilers and Git, for the few packages that are built on install. The
/// slim images have none, so they are added when an install needs them.
const TOOLS: &str = "apt-get update && apt-get install -y --no-install-recommends \
                     python3 make g++ git ca-certificates && rm -rf /var/lib/apt/lists/*";

impl Manager {
    /// Decides by the `packageManager` field, then by the lock file.
    pub(crate) fn detect(tree: Tree<'_>, folder: &str, manifest: &Manifest) -> Self {
        let named = manifest
            .text(&["packageManager"])
            .and_then(|field| {
                let (name, version) = field.split_once('@').unwrap_or((field, ""));
                Some((by_name(name)?, version.to_owned()))
            })
            .or_else(|| {
                let field = |key| manifest.text(&["devEngines", "packageManager", key]);
                let version = field("version").unwrap_or_default();
                Some((by_name(field("name")?)?, version.to_owned()))
            });
        let locked_by = LOCK_FILES
            .iter()
            .find(|(name, _)| tree.is_file(&join(folder, name)))
            .map(|(_, kind)| *kind);
        let (kind, asked) = match (named, locked_by) {
            (Some((kind, version)), _) => (kind, Some(version)),
            (None, Some(kind)) => (kind, None),
            (None, None) if manifest.has("@types/bun") || manifest.has("bun-types") => {
                (Kind::Bun, None)
            }
            (None, None) => (Kind::Npm, None),
        };
        match kind {
            Kind::Npm => Self::plain(Kind::Npm, None, has(tree, folder, NPM_LOCKS)),
            Kind::Pnpm => Self::pnpm(tree, folder, manifest, asked),
            Kind::Bun => Self::bun(tree, folder, manifest, asked),
            Kind::Yarn | Kind::Berry => Self::yarn(tree, folder, asked),
        }
    }

    fn plain(kind: Kind, version: Option<Version>, locked: bool) -> Self {
        Self {
            kind,
            version,
            locked,
            plug_and_play: false,
            own_release: false,
        }
    }

    fn pnpm(tree: Tree<'_>, folder: &str, manifest: &Manifest, asked: Option<String>) -> Self {
        let lock = tree.text(&join(folder, "pnpm-lock.yaml"), 64 << 20).ok();
        let workspace = tree.small(&join(folder, "pnpm-workspace.yaml"));
        let usual = pnpm_line(lock.as_deref(), workspace.as_deref());
        let lines = std::iter::once(usual).chain((7..=12).rev());
        let version = asked
            .as_deref()
            .or_else(|| manifest.text(&["engines", "pnpm"]))
            .and_then(|a| choose(a, lines))
            .unwrap_or(Version::line(usual));
        Self::plain(Kind::Pnpm, Some(version), lock.is_some())
    }

    fn bun(tree: Tree<'_>, folder: &str, manifest: &Manifest, asked: Option<String>) -> Self {
        let file = tree.small(&join(folder, ".bun-version"));
        let version = [
            asked.as_deref(),
            file.as_deref(),
            manifest.text(&["engines", "bun"]),
        ]
        .into_iter()
        .flatten()
        .find_map(|a| choose(a, [1]))
        .unwrap_or(Version::line(1));
        Self::plain(
            Kind::Bun,
            Some(version),
            has(tree, folder, &["bun.lock", "bun.lockb"]),
        )
    }

    fn yarn(tree: Tree<'_>, folder: &str, asked: Option<String>) -> Self {
        let lock = tree.text(&join(folder, "yarn.lock"), 64 << 20).ok();
        let settings = tree.small(&join(folder, ".yarnrc.yml"));
        let setting = |key: &str| {
            let lines = settings.as_deref().unwrap_or_default().lines();
            lines
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.trim_end() == key)
                .map(|(_, v)| v.trim().trim_matches(['"', '\'']).to_owned())
        };
        let version = asked.as_deref().and_then(|a| choose(a, [4, 3, 2, 1]));
        let modern = match version {
            Some(v) => v.major > 1,
            None => {
                settings.is_some() || lock.as_deref().is_some_and(|l| l.contains("\n__metadata:"))
            }
        };
        if !modern {
            return Self::plain(Kind::Yarn, version, lock.is_some());
        }
        let linker = setting("nodeLinker");
        Self {
            plug_and_play: linker.is_none_or(|l| l == "pnp"),
            own_release: setting("yarnPath").is_some(),
            ..Self::plain(
                Kind::Berry,
                Some(version.unwrap_or(Version::line(4))),
                lock.is_some(),
            )
        }
    }

    pub(crate) fn name(&self) -> &'static str {
        match self.kind {
            Kind::Npm => "npm",
            Kind::Pnpm => "pnpm",
            Kind::Yarn | Kind::Berry => "yarn",
            Kind::Bun => "bun",
        }
    }

    /// The words that run a script of `package.json`.
    pub(crate) fn run(&self, script: &str) -> Vec<String> {
        [self.name(), "run", script].map(str::to_owned).to_vec()
    }

    /// Installs the manager itself. Bun comes in an image, npm with Node.
    pub(crate) fn set_up(&self, d: &mut Dockerfile) {
        let version = |usual: Version| self.version.unwrap_or(usual);
        let package = match self.kind {
            Kind::Npm | Kind::Bun => return,
            Kind::Pnpm => format!("pnpm@{}", version(Version::line(9))),
            // Yarn 1 hands over to the release in the repository.
            Kind::Berry if self.own_release => "yarn@1".into(),
            Kind::Yarn => "yarn@1".into(),
            Kind::Berry => format!("@yarnpkg/cli-dist@{}", version(Version::line(4))),
        };
        if self.kind == Kind::Berry {
            // Its cache would be in root's home, which the app cannot read.
            d.line("ENV YARN_ENABLE_GLOBAL_CACHE=false YARN_ENABLE_TELEMETRY=0");
        }
        // Forced, because older Node images bring a Yarn of their own.
        const INSTALL: &str = r#"npm install -g --force "$1" && rm -rf "$npm_config_cache""#;
        d.script(INSTALL, &[package]);
    }

    /// Installs the dependencies, and once more with compilers if that
    /// fails. What was downloaded does not stay in the image. pnpm unpacks
    /// one package after the other: up to version 11 it takes 1.2 GiB for a
    /// new Next.js app otherwise, more than a build may have, and 0.6 GiB
    /// like this, in the same time.
    pub(crate) fn install(&self, d: &mut Dockerfile) {
        let (command, clean) = match (self.kind, self.locked) {
            (Kind::Npm, true) => ("npm ci", NPM_CLEAN),
            (Kind::Npm, false) => ("npm install", NPM_CLEAN),
            (Kind::Pnpm, true) => (
                "pnpm install --frozen-lockfile --network-concurrency 1 --store-dir /tmp/store",
                "rm -rf /tmp/store",
            ),
            (Kind::Pnpm, false) => (
                "pnpm install --no-frozen-lockfile --network-concurrency 1 --store-dir /tmp/store",
                "rm -rf /tmp/store",
            ),
            (Kind::Yarn, true) => (
                "yarn install --frozen-lockfile --non-interactive --cache-folder /tmp/yarn",
                "rm -rf /tmp/yarn",
            ),
            (Kind::Yarn, false) => (
                "yarn install --non-interactive --cache-folder /tmp/yarn",
                "rm -rf /tmp/yarn",
            ),
            (Kind::Berry, true) => ("yarn install --immutable", BERRY_CLEAN),
            (Kind::Berry, false) => ("yarn install --no-immutable", BERRY_CLEAN),
            (Kind::Bun, true) => ("bun install --frozen-lockfile", BUN_CLEAN),
            (Kind::Bun, false) => ("bun install", BUN_CLEAN),
        };
        d.shell(&[
            "(", command, " || { ", TOOLS, " && ", command, "; }) && ", clean,
        ]);
    }
}

const NPM_LOCKS: &[&str] = &["package-lock.json", "npm-shrinkwrap.json"];
const NPM_CLEAN: &str = r#"rm -rf "$npm_config_cache""#;
const BUN_CLEAN: &str = r#"rm -rf "$BUN_INSTALL_CACHE_DIR""#;
/// With `node_modules` the cache is a second copy; without, it is all.
const BERRY_CLEAN: &str = "if [ -d node_modules ]; then rm -rf .yarn/cache; fi";

fn has(tree: Tree<'_>, folder: &str, names: &[&str]) -> bool {
    names.iter().any(|n| tree.is_file(&join(folder, n)))
}

fn by_name(name: &str) -> Option<Kind> {
    match name.trim() {
        "npm" => Some(Kind::Npm),
        "pnpm" => Some(Kind::Pnpm),
        "yarn" => Some(Kind::Yarn),
        "bun" => Some(Kind::Bun),
        _ => None,
    }
}

/// The pnpm that fits the lock file. pnpm 9 to 12 write the same format; 9
/// is the least strict about it and about packages that run scripts. It
/// refuses a `pnpm-workspace.yaml` that only holds settings, though, and
/// each later line has a setting of its own.
fn pnpm_line(lock: Option<&str>, workspace: Option<&str>) -> u32 {
    let format = lock
        .and_then(|l| l.lines().find_map(|l| l.strip_prefix("lockfileVersion:")))
        .map(|v| v.trim().trim_matches(['"', '\'']));
    let has = |key: &str| workspace.is_some_and(|w| w.lines().any(|l| l.starts_with(key)));
    match format {
        Some(f) if f.starts_with("5.") => 7,
        Some(f) if f.starts_with("6.") => 8,
        _ if has("allowBuilds:") => 12,
        _ if workspace.is_some() && !has("packages:") => 10,
        _ if has("onlyBuiltDependencies:") => 10,
        _ => 9,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::detect::dockerfile::Image;
    use serde_json::{Value, json};

    fn detect(files: &[(&str, &str)], manifest: Value) -> Manager {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        Manager::detect(Tree::new(dir.path()), "", &Manifest::of(manifest))
    }

    fn shown(m: &Manager) -> (Kind, Option<String>, bool) {
        (m.kind, m.version.map(|v| v.to_string()), m.locked)
    }

    #[test]
    fn the_field_decides_before_the_lock_file() {
        let lock = [("yarn.lock", "# yarn lockfile v1\n")];
        let m = detect(&lock, json!({"packageManager": "pnpm@10.2.1+sha512.ab"}));
        assert_eq!(shown(&m), (Kind::Pnpm, Some("10.2.1".into()), false));
        assert_eq!(shown(&detect(&lock, json!({}))), (Kind::Yarn, None, true));
        let dev = json!({"devEngines": {"packageManager": {"name": "bun", "version": "^1.2"}}});
        assert_eq!(
            shown(&detect(&[], dev)),
            (Kind::Bun, Some("1".into()), false)
        );
        // Not one we know, or not a version: the lock file is what is left.
        let m = detect(&lock, json!({"packageManager": "corepack@1"}));
        assert_eq!(m.kind, Kind::Yarn);
        assert_eq!(
            shown(&detect(&[], json!({}))),
            (Kind::Npm, None, false),
            "npm when nothing says otherwise"
        );
        assert_eq!(
            detect(&[], json!({"devDependencies": {"@types/bun": "*"}})).kind,
            Kind::Bun
        );
    }

    #[test]
    fn pnpm_versions() {
        let version = |lock: &str, workspace: Option<&str>, manifest: Value| {
            let mut files = vec![("pnpm-lock.yaml", lock)];
            files.extend(workspace.map(|w| ("pnpm-workspace.yaml", w)));
            detect(&files, manifest).version.unwrap().to_string()
        };
        let nine = "lockfileVersion: '9.0'\n";
        assert_eq!(version("lockfileVersion: 5.4\n", None, json!({})), "7");
        assert_eq!(version("lockfileVersion: '6.0'\n", None, json!({})), "8");
        assert_eq!(version(nine, None, json!({})), "9");
        assert_eq!(
            version(nine, Some("packages:\n  - 'a/*'\n"), json!({})),
            "9"
        );
        assert_eq!(
            version(nine, Some("onlyBuiltDependencies:\n  - x\n"), json!({})),
            "10"
        );
        assert_eq!(
            version(nine, Some("allowBuilds:\n  x: true\n"), json!({})),
            "12"
        );
        // The range allows the usual one, or it does not.
        let engines = |r: &str| json!({"engines": {"pnpm": r}});
        assert_eq!(version(nine, None, engines(">=9")), "9");
        assert_eq!(version(nine, None, engines(">=10 <12")), "11");
    }

    #[test]
    fn yarn_versions() {
        let berry = "# comment\n\n__metadata:\n  version: 8\n";
        let m = detect(&[("yarn.lock", berry)], json!({}));
        assert_eq!(shown(&m), (Kind::Berry, Some("4".into()), true));
        assert!(m.plug_and_play);
        let files = [
            ("yarn.lock", berry),
            (
                ".yarnrc.yml",
                "nodeLinker: node-modules\nyarnPath: .yarn/releases/yarn-3.8.7.cjs\n",
            ),
        ];
        let m = detect(&files, json!({"packageManager": "yarn@3.8.7"}));
        assert!(!m.plug_and_play && m.own_release);
        let mut d = Dockerfile::from(&Image::new("node", Version::line(26), "-slim"));
        m.set_up(&mut d);
        assert!(d.finish().contains("\"yarn@1\""));
    }

    #[test]
    fn without_a_lock_file_the_install_may_change() {
        let text = |m: Manager| {
            let mut d = Dockerfile::from(&Image::new("node", Version::line(26), "-slim"));
            m.install(&mut d);
            d.finish()
        };
        assert!(text(detect(&[], json!({}))).contains("(npm install || {"));
        let lock = [("package-lock.json", "{}")];
        assert!(text(detect(&lock, json!({}))).contains("(npm ci || {"));
    }
}
