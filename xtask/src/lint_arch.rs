//! Architecture lint. Reads the resolved dependency graph from
//! `cargo metadata` and enforces the blueprint's dependency rules:
//!
//! 1. `kh-core` and `kh-protocol` are pure: no Tokio, no I/O or network
//!    crates, even transitively.
//! 2. `keelhost-helper` depends on no workspace crate except `kh-protocol`,
//!    and never (even transitively) on `kh-api`, `kh-ai`, `kh-store` or an
//!    HTTP crate.
//! 3. `kh-ai` and `kh-mcp` never depend (even transitively) on `kh-deploy`
//!    or `kh-protocol`, so AI cannot reach the helper by construction.
//! 4. `kh-api` is the only workspace crate that depends directly on an HTTP
//!    server framework. The web UI calls the generated client only: no
//!    `fetch(` in `apps/web/src` outside `src/lib/api/`.
//!
//! Dev-dependencies are ignored: tests may use anything.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use anyhow::Context;
use cargo_metadata::{DependencyKind, MetadataCommand};

pub(crate) const PURE_CRATES: &[&str] = &["kh-core", "kh-protocol"];

/// Crates that imply an async runtime, I/O, a database or networking.
pub(crate) const IO_CRATES: &[&str] = &[
    "tokio",
    "async-std",
    "smol",
    "mio",
    "socket2",
    "hyper",
    "http",
    "h2",
    "reqwest",
    "ureq",
    "axum",
    "tower",
    "rusqlite",
    "libsqlite3-sys",
    "sqlx",
    "rustix",
    "nix",
    "libc",
];

/// Any HTTP client or server crate.
pub(crate) const HTTP_CRATES: &[&str] = &[
    "hyper",
    "http",
    "h2",
    "reqwest",
    "ureq",
    "isahc",
    "surf",
    "attohttpc",
    "axum",
    "axum-core",
    "tower",
    "tower-http",
    "actix-web",
    "warp",
    "poem",
    "rocket",
    "salvo",
];

/// HTTP server frameworks: only kh-api may depend on these directly.
pub(crate) const HTTP_SERVER_CRATES: &[&str] = &[
    "axum",
    "axum-core",
    "tower-http",
    "actix-web",
    "warp",
    "poem",
    "rocket",
    "salvo",
];

pub(crate) const HELPER: &str = "keelhost-helper";
pub(crate) const HELPER_ALLOWED_WORKSPACE_DEPS: &[&str] = &["kh-protocol"];
pub(crate) const HELPER_FORBIDDEN: &[&str] = &["kh-api", "kh-ai", "kh-store"];
pub(crate) const AI: &[&str] = &["kh-ai", "kh-mcp"];
pub(crate) const AI_FORBIDDEN: &[&str] = &["kh-deploy", "kh-protocol"];
pub(crate) const HTTP_SERVER_OWNER: &str = "kh-api";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Violation {
    pub(crate) rule: &'static str,
    pub(crate) package: String,
    pub(crate) detail: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}: {}", self.rule, self.package, self.detail)
    }
}

/// Normal + build dependency graph by package name.
#[derive(Debug, Default, Clone)]
pub(crate) struct Graph {
    pub(crate) deps: BTreeMap<String, BTreeSet<String>>,
    pub(crate) workspace: BTreeSet<String>,
}

impl Graph {
    pub(crate) fn add(&mut self, pkg: &str, deps: &[&str]) {
        let entry = self.deps.entry(pkg.to_owned()).or_default();
        entry.extend(deps.iter().map(|d| (*d).to_owned()));
        for d in deps {
            self.deps.entry((*d).to_owned()).or_default();
        }
    }

    pub(crate) fn direct(&self, pkg: &str) -> BTreeSet<String> {
        self.deps.get(pkg).cloned().unwrap_or_default()
    }

    /// Every package reachable from `pkg`, excluding `pkg` itself.
    pub(crate) fn transitive(&self, pkg: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<String> = self.direct(pkg).into_iter().collect();
        while let Some(next) = stack.pop() {
            if seen.insert(next.clone()) {
                stack.extend(self.direct(&next));
            }
        }
        seen
    }

    pub(crate) fn from_metadata(meta: &cargo_metadata::Metadata) -> anyhow::Result<Self> {
        let resolve = meta
            .resolve
            .as_ref()
            .context("cargo metadata has no resolve graph")?;
        let names: BTreeMap<_, _> = meta
            .packages
            .iter()
            .map(|p| (p.id.clone(), p.name.to_string()))
            .collect();
        let mut graph = Graph::default();
        for member in &meta.workspace_members {
            if let Some(name) = names.get(member) {
                graph.workspace.insert(name.clone());
            }
        }
        for node in &resolve.nodes {
            let name = names
                .get(&node.id)
                .context("unknown package id in resolve")?;
            let deps: Vec<&str> = node
                .deps
                .iter()
                .filter(|d| {
                    d.dep_kinds
                        .iter()
                        .any(|k| k.kind != DependencyKind::Development)
                })
                .filter_map(|d| names.get(&d.pkg).map(String::as_str))
                .collect();
            graph.add(name, &deps);
        }
        Ok(graph)
    }
}

pub(crate) fn check(graph: &Graph) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut flag = |rule: &'static str, package: &str, detail: String| {
        out.push(Violation {
            rule,
            package: package.to_owned(),
            detail,
        });
    };

    // Rule 1: pure crates.
    for pkg in PURE_CRATES {
        if !graph.deps.contains_key(*pkg) {
            continue;
        }
        let all = graph.transitive(pkg);
        for bad in IO_CRATES.iter().filter(|c| all.contains(**c)) {
            flag(
                "pure-core",
                pkg,
                format!("must not depend on `{bad}` (I/O, runtime or network)"),
            );
        }
        for ws in all.iter().filter(|d| graph.workspace.contains(*d)) {
            if !PURE_CRATES.contains(&ws.as_str()) {
                flag(
                    "pure-core",
                    pkg,
                    format!("must not depend on workspace crate `{ws}`"),
                );
            }
        }
    }

    // Rule 2: the root helper stays minimal.
    if graph.deps.contains_key(HELPER) {
        let all = graph.transitive(HELPER);
        for ws in all.iter().filter(|d| graph.workspace.contains(*d)) {
            if !HELPER_ALLOWED_WORKSPACE_DEPS.contains(&ws.as_str()) {
                flag(
                    "helper-minimal",
                    HELPER,
                    format!("must not depend on workspace crate `{ws}`"),
                );
            }
        }
        for bad in HELPER_FORBIDDEN.iter().filter(|c| all.contains(**c)) {
            if !graph.workspace.contains(*bad) {
                flag(
                    "helper-minimal",
                    HELPER,
                    format!("must not depend on `{bad}`"),
                );
            }
        }
        for bad in HTTP_CRATES.iter().filter(|c| all.contains(**c)) {
            flag(
                "helper-minimal",
                HELPER,
                format!("must not depend on HTTP crate `{bad}`"),
            );
        }
    }

    // Rule 3: AI cannot reach the helper.
    for ai in AI.iter().filter(|c| graph.deps.contains_key(**c)) {
        let all = graph.transitive(ai);
        for bad in AI_FORBIDDEN.iter().filter(|c| all.contains(**c)) {
            flag("ai-isolated", ai, format!("must not depend on `{bad}`"));
        }
    }

    // Rule 4: only kh-api serves HTTP.
    for pkg in graph
        .workspace
        .iter()
        .filter(|p| p.as_str() != HTTP_SERVER_OWNER)
    {
        let direct = graph.direct(pkg);
        for bad in HTTP_SERVER_CRATES.iter().filter(|c| direct.contains(**c)) {
            flag(
                "http-in-api-only",
                pkg,
                format!("depends on HTTP server crate `{bad}`; only {HTTP_SERVER_OWNER} may"),
            );
        }
    }

    out
}

/// Rule 4, web half: the UI uses the generated client, never raw `fetch(`.
pub(crate) fn check_web(web_src: &Path) -> anyhow::Result<Vec<Violation>> {
    let mut out = Vec::new();
    if !web_src.exists() {
        return Ok(out);
    }
    let api_dir = web_src.join("lib").join("api");
    let mut stack = vec![web_src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?
        {
            let path = entry?.path();
            if path.is_dir() {
                if path != api_dir {
                    stack.push(path);
                }
                continue;
            }
            let is_code = matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("ts" | "js" | "svelte")
            );
            if !is_code {
                continue;
            }
            let text = std::fs::read_to_string(&path)?;
            for (i, line) in text.lines().enumerate() {
                if line.contains("fetch(") {
                    out.push(Violation {
                        rule: "http-in-api-only",
                        package: "apps/web".to_owned(),
                        detail: format!(
                            "{}:{}: raw fetch(); use the generated client in src/lib/api",
                            path.display(),
                            i + 1
                        ),
                    });
                }
            }
        }
    }
    Ok(out)
}

pub(crate) fn run_on_manifest(manifest: &Path) -> anyhow::Result<Vec<Violation>> {
    let meta = MetadataCommand::new()
        .manifest_path(manifest)
        .exec()
        .context("running cargo metadata")?;
    let graph = Graph::from_metadata(&meta)?;
    Ok(check(&graph))
}

pub(crate) fn run(root: &Path) -> anyhow::Result<Vec<Violation>> {
    let mut out = run_on_manifest(&root.join("Cargo.toml"))?;
    out.extend(check_web(&root.join("apps").join("web").join("src"))?);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph shaped like the real workspace, with no violations.
    fn healthy() -> Graph {
        let mut g = Graph::default();
        for ws in [
            "kh-core",
            "kh-protocol",
            "kh-policy",
            "kh-deploy",
            "kh-ai",
            "kh-mcp",
            "kh-api",
            "kh-store",
            "keelhost",
            "keelhost-helper",
        ] {
            g.workspace.insert(ws.to_owned());
        }
        g.add("kh-core", &["serde", "thiserror"]);
        g.add("kh-protocol", &["serde", "serde_json", "thiserror"]);
        g.add("kh-policy", &["kh-core", "sha2"]);
        g.add("kh-deploy", &["kh-core", "kh-protocol"]);
        g.add("kh-ai", &["kh-core"]);
        g.add("kh-mcp", &["kh-ai", "kh-core"]);
        g.add("kh-api", &["axum", "kh-core", "tokio"]);
        g.add("axum", &["hyper", "tower"]);
        g.add("keelhost", &["kh-api", "kh-deploy", "tokio"]);
        g.add("keelhost-helper", &["kh-protocol", "rustix", "serde_json"]);
        g
    }

    fn rules(g: &Graph) -> Vec<&'static str> {
        check(g).iter().map(|v| v.rule).collect()
    }

    #[test]
    fn healthy_graph_passes() {
        assert_eq!(check(&healthy()), vec![]);
    }

    #[test]
    fn core_with_tokio_fails() {
        let mut g = healthy();
        g.add("kh-core", &["tokio"]);
        assert_eq!(rules(&g), vec!["pure-core"]);
    }

    #[test]
    fn protocol_with_transitive_io_fails() {
        let mut g = healthy();
        g.add("innocent-looking", &["mio"]);
        g.add("kh-protocol", &["innocent-looking"]);
        assert_eq!(rules(&g), vec!["pure-core"]);
    }

    #[test]
    fn helper_with_store_or_core_fails() {
        let mut g = healthy();
        g.add("keelhost-helper", &["kh-store"]);
        assert_eq!(rules(&g), vec!["helper-minimal"]);

        let mut g = healthy();
        g.add("kh-protocol", &["kh-core"]);
        // kh-core is pure so rule 1 allows it, but the helper now reaches it.
        assert_eq!(rules(&g), vec!["helper-minimal"]);
    }

    #[test]
    fn helper_with_http_client_fails() {
        let mut g = healthy();
        g.add("keelhost-helper", &["ureq"]);
        assert_eq!(rules(&g), vec!["helper-minimal"]);
    }

    #[test]
    fn ai_reaching_deploy_fails() {
        let mut g = healthy();
        g.add("kh-ai", &["kh-deploy"]);
        let r = rules(&g);
        assert!(r.iter().all(|x| *x == "ai-isolated"));
        // Reaches both kh-deploy and (through it) kh-protocol, and so does
        // kh-mcp.
        assert_eq!(r.len(), 4);

        let mut g = healthy();
        g.add("kh-mcp", &["kh-protocol"]);
        assert_eq!(rules(&g), vec!["ai-isolated"]);
    }

    #[test]
    fn http_server_outside_api_fails() {
        let mut g = healthy();
        g.add("kh-deploy", &["axum"]);
        assert_eq!(rules(&g), vec!["http-in-api-only"]);
    }

    #[test]
    fn raw_fetch_in_web_fails_but_generated_client_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path();
        std::fs::create_dir_all(src.join("lib/api")).unwrap();
        std::fs::create_dir_all(src.join("routes")).unwrap();
        std::fs::write(
            src.join("lib/api/client.ts"),
            "export const get = () => fetch('/api');",
        )
        .unwrap();
        std::fs::write(
            src.join("routes/+page.svelte"),
            "<script>let x = 1;</script>",
        )
        .unwrap();
        assert!(check_web(src).unwrap().is_empty());
        std::fs::write(src.join("routes/+page.ts"), "await fetch('/api/apps');").unwrap();
        assert_eq!(check_web(src).unwrap().len(), 1);
    }

    /// End to end through real `cargo metadata`: a throwaway workspace where
    /// kh-core depends on a local crate named `tokio` must fail.
    #[test]
    fn fails_on_a_real_violating_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |rel: &str, body: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        };
        write(
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"kh-core\", \"tokio\"]\n",
        );
        write(
            "kh-core/Cargo.toml",
            "[package]\nname = \"kh-core\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\ntokio = { path = \"../tokio\" }\n",
        );
        write("kh-core/src/lib.rs", "");
        write(
            "tokio/Cargo.toml",
            "[package]\nname = \"tokio\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        );
        write("tokio/src/lib.rs", "");

        let violations = run_on_manifest(&root.join("Cargo.toml")).unwrap();
        assert!(!violations.is_empty());
        assert!(
            violations
                .iter()
                .all(|v| v.rule == "pure-core" && v.package == "kh-core")
        );
        assert!(
            violations.iter().any(|v| v.detail.contains("`tokio` (I/O")),
            "{violations:?}"
        );
    }
}
