//! The third-party part of a release: every library in the binaries and
//! the web UI, as a license file for people and a CycloneDX SBOM for tools.
//!
//! It reads what was really built or locked: `cargo metadata` for the Rust
//! programs, the module list inside the Caddy binary, and the packages the
//! web UI imports. License texts come from the packages themselves, so a
//! package that is not downloaded is an error, not a gap.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail, ensure};
use cargo_metadata::{DependencyKind, MetadataCommand};
use serde_json::{Value, json};

/// The programs in a release.
const PROGRAMS: [&str; 3] = ["keelhost", "keelhost-helper", "keel"];
const TARGET: &str = "x86_64-unknown-linux-gnu";
/// Part of every web build without an import of its own in `apps/web/src`.
const WEB_RUNTIME: [&str; 1] = ["@sveltejs/kit"];
const LICENSE_NAMES: [&str; 6] = [
    "LICENSE",
    "LICENCE",
    "COPYING",
    "COPYRIGHT",
    "NOTICE",
    "UNLICENSE",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Cargo,
    Go,
    Npm,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Component {
    pub(crate) kind: Kind,
    pub(crate) name: String,
    pub(crate) version: String,
    /// What the package declares, as an SPDX expression.
    pub(crate) license: Option<String>,
    pub(crate) dir: PathBuf,
}

impl Component {
    fn purl(&self) -> String {
        let (kind, version) = match self.kind {
            Kind::Cargo => ("cargo", self.version.clone()),
            Kind::Go => ("golang", self.version.replace('+', "%2B")),
            Kind::Npm => ("npm", self.version.clone()),
        };
        format!("pkg:{kind}/{}@{version}", self.name.replace('@', "%40"))
    }
}

/// Writes `THIRD-PARTY-LICENSES.txt` and `sbom.cdx.json` into `out`.
pub(crate) fn run(root: &Path, caddy: &Path, out: &Path) -> anyhow::Result<usize> {
    let (version, mut all) = rust_components(root)?;
    all.extend(go_components(caddy)?);
    all.extend(web_components(root)?);
    all.sort();
    all.dedup();
    std::fs::create_dir_all(out)?;
    std::fs::write(out.join("THIRD-PARTY-LICENSES.txt"), licenses(&all)?)?;
    let mut bom = serde_json::to_string_pretty(&sbom(&version, &all))?;
    bom.push('\n');
    std::fs::write(out.join("sbom.cdx.json"), bom)?;
    Ok(all.len())
}

/// The workspace version and every crate linked into [`PROGRAMS`].
fn rust_components(root: &Path) -> anyhow::Result<(String, Vec<Component>)> {
    let meta = MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .other_options(vec![
            "--locked".into(),
            "--filter-platform".into(),
            TARGET.into(),
        ])
        .exec()
        .context("cargo metadata")?;
    let resolve = meta.resolve.as_ref().context("no resolve graph")?;
    let nodes: BTreeMap<_, _> = resolve.nodes.iter().map(|n| (&n.id, n)).collect();
    let mut stack: Vec<_> = meta
        .packages
        .iter()
        .filter(|p| PROGRAMS.contains(&p.name.as_str()))
        .collect::<Vec<_>>();
    ensure!(stack.len() == PROGRAMS.len(), "a program is missing");
    let version = stack[0].version.to_string();
    let mut seen: BTreeSet<_> = stack.iter().map(|p| &p.id).collect();
    let mut out = Vec::new();
    while let Some(package) = stack.pop() {
        if package.source.is_some() {
            out.push(Component {
                kind: Kind::Cargo,
                name: package.name.to_string(),
                version: package.version.to_string(),
                // Older crates write "MIT/Apache-2.0".
                license: package.license.as_ref().map(|l| l.replace('/', " OR ")),
                dir: package
                    .manifest_path
                    .parent()
                    .context("crate without a directory")?
                    .into(),
            });
        }
        let node = nodes.get(&package.id).context("crate not resolved")?;
        for dep in &node.deps {
            let linked = dep
                .dep_kinds
                .iter()
                .any(|k| k.kind == DependencyKind::Normal);
            if linked && seen.insert(&dep.pkg) {
                stack.push(&meta[&dep.pkg]);
            }
        }
    }
    Ok((version, out))
}

fn output(program: &str, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("running {program}"))?;
    ensure!(
        out.status.success(),
        "{program} {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?)
}

/// The modules `go version -m` lists, as `(path, version)`, and the Go
/// version. A replaced module counts as its replacement.
pub(crate) fn parse_go_modules(text: &str) -> anyhow::Result<(String, Vec<(String, String)>)> {
    let go = text
        .lines()
        .next()
        .and_then(|l| l.rsplit_once(": go"))
        .map(|(_, v)| v.trim().to_owned())
        .context("not a Go program")?;
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["dep", path, version, ..] => out.push(((*path).into(), (*version).into())),
            ["=>", path, version, ..] => {
                let last = out.last_mut().context("a replacement without a module")?;
                *last = ((*path).into(), (*version).into());
            }
            _ => {}
        }
    }
    Ok((go, out))
}

/// The module cache writes `BurntSushi` as `!burnt!sushi`.
pub(crate) fn escape_module(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        if c.is_ascii_uppercase() {
            out.push('!');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn go_components(caddy: &Path) -> anyhow::Result<Vec<Component>> {
    let caddy = caddy.to_str().context("the Caddy path is not UTF-8")?;
    let (go, modules) = parse_go_modules(&output("go", &["version", "-m", caddy])?)?;
    ensure!(!modules.is_empty(), "{caddy} lists no modules");
    let cache = PathBuf::from(output("go", &["env", "GOMODCACHE"])?.trim());
    let goroot = PathBuf::from(output("go", &["env", "GOROOT"])?.trim());
    let mut out: Vec<Component> = modules
        .into_iter()
        .map(|(name, version)| Component {
            kind: Kind::Go,
            dir: cache.join(format!(
                "{}@{}",
                escape_module(&name),
                escape_module(&version)
            )),
            name,
            version,
            license: None,
        })
        .collect();
    out.push(Component {
        kind: Kind::Go,
        name: "std".into(),
        version: go,
        license: Some("BSD-3-Clause".into()),
        dir: goroot,
    });
    Ok(out)
}

/// The package of an import such as `@a/b/c` or `a/b`; `None` for the
/// app's own files.
pub(crate) fn package_of(specifier: &str) -> Option<String> {
    let mut parts = specifier.split('/');
    let first = parts.next()?;
    if first.is_empty() || first.starts_with(['.', '#', '$']) || first.contains(':') {
        return None;
    }
    if first.starts_with('@') {
        return Some(format!("{first}/{}", parts.next()?));
    }
    Some(first.to_owned())
}

/// The quoted strings after `from`, `import` and `import(` in `source`.
pub(crate) fn imports(source: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for word in ["from", "import"] {
        for (at, _) in source.match_indices(word) {
            let rest = source[at + word.len()..].trim_start_matches([' ', '(']);
            let Some(quote) = rest.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
                continue;
            };
            if let Some((specifier, _)) = rest[1..].split_once(quote) {
                out.push(specifier);
            }
        }
    }
    out
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            source_files(&path, out)?;
        } else if path
            .extension()
            .is_some_and(|e| ["ts", "js", "svelte", "css"].iter().any(|x| e == *x))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// The packages the web UI imports, with everything they depend on.
fn web_components(root: &Path) -> anyhow::Result<Vec<Component>> {
    let web = root.join("apps/web");
    let mut files = Vec::new();
    source_files(&web.join("src"), &mut files)?;
    let mut wanted: BTreeSet<String> = WEB_RUNTIME.iter().map(|p| (*p).to_owned()).collect();
    for file in files {
        let text = std::fs::read_to_string(&file)?;
        wanted.extend(imports(&text).into_iter().filter_map(package_of));
    }
    let mut stack: Vec<(String, PathBuf)> = wanted.into_iter().map(|p| (p, web.clone())).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    while let Some((name, from)) = stack.pop() {
        let dir = resolve_package(&name, &from)
            .with_context(|| format!("{name} is not installed; run bun install"))?;
        if !seen.insert(dir.clone()) {
            continue;
        }
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("package.json"))?)?;
        for dep in manifest["dependencies"]
            .as_object()
            .into_iter()
            .flat_map(|o| o.keys())
        {
            stack.push((dep.clone(), dir.clone()));
        }
        out.push(Component {
            kind: Kind::Npm,
            name,
            version: manifest["version"].as_str().unwrap_or_default().to_owned(),
            license: manifest["license"].as_str().map(str::to_owned),
            dir,
        });
    }
    Ok(out)
}

/// Node's lookup: `node_modules` here, then in every directory above.
fn resolve_package(name: &str, from: &Path) -> Option<PathBuf> {
    from.ancestors()
        .map(|d| d.join("node_modules").join(name))
        .find(|d| d.join("package.json").is_file())
        .and_then(|d| d.canonicalize().ok())
}

/// The license and notice files directly in `dir`.
fn license_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("{} is missing; build the release first", dir.display()))?;
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_uppercase())
                .unwrap_or_default();
            p.is_file() && LICENSE_NAMES.iter().any(|l| name.starts_with(l))
        })
        .collect();
    out.sort();
    Ok(out)
}

/// Every license text once, under the names of the packages it covers.
pub(crate) fn licenses(components: &[Component]) -> anyhow::Result<String> {
    let mut texts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut without: BTreeSet<String> = BTreeSet::new();
    for c in components {
        let label = format!("{} {}", c.name, c.version);
        let files = license_files(&c.dir)?;
        if files.is_empty() {
            let Some(license) = &c.license else {
                bail!("{label} has no license file and declares no license");
            };
            without.insert(format!("{label}: {license}"));
        }
        for file in files {
            let raw = std::fs::read(&file)?;
            let text = String::from_utf8_lossy(&raw).replace("\r\n", "\n");
            texts
                .entry(text.trim().to_owned())
                .or_default()
                .insert(label.clone());
        }
    }
    let rule = "=".repeat(78);
    let mut out = String::from(
        "Keelhost contains the software below. The license texts were copied from\n\
         the packages. Fonts, icons and editor parts of the web UI are also listed\n\
         in bundle/web/third-party-notices.txt.\n",
    );
    let mut sections: Vec<(Vec<String>, String)> = texts
        .into_iter()
        .map(|(text, names)| (names.into_iter().collect(), text))
        .collect();
    sections.sort();
    for (names, text) in sections {
        out.push_str(&format!(
            "\n{rule}\n{}\n{rule}\n\n{text}\n",
            names.join("\n")
        ));
    }
    if !without.is_empty() {
        out.push_str(&format!(
            "\n{rule}\nThese packages carry no license file of their own. They declare:\n{rule}\n\n"
        ));
        for line in without {
            out.push_str(&line);
            out.push('\n');
        }
    }
    Ok(out)
}

pub(crate) fn sbom(version: &str, components: &[Component]) -> Value {
    let list: Vec<Value> = components
        .iter()
        .map(|c| {
            let purl = c.purl();
            let mut v = json!({
                "type": "library",
                "bom-ref": purl,
                "name": c.name,
                "version": c.version,
                "purl": purl,
            });
            if let Some(license) = &c.license {
                v["licenses"] = json!([{ "expression": license }]);
            }
            v
        })
        .collect();
    json!({
        "bomFormat": "CycloneDX",
        "specVersion": "1.6",
        "version": 1,
        "metadata": {
            "component": { "type": "application", "bom-ref": "keelhost", "name": "keelhost", "version": version }
        },
        "components": list,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_modules_with_a_replacement() {
        let text = "caddy: go1.27.5\n\tpath\tcaddy\n\tmod\tcaddy\t(devel)\t\n\
                    \tdep\tgithub.com/BurntSushi/toml\tv1.5.0\th1:x=\n\
                    \tdep\tgithub.com/a/b\tv1.0.0\n\t=>\tgithub.com/c/b\tv1.0.1\th1:y=\n\
                    \tbuild\t-compiler=gc\n";
        let (go, modules) = parse_go_modules(text).unwrap();
        assert_eq!(go, "1.27.5");
        assert_eq!(
            modules,
            [
                ("github.com/BurntSushi/toml".into(), "v1.5.0".into()),
                ("github.com/c/b".to_owned(), "v1.0.1".to_owned()),
            ]
        );
        assert_eq!(escape_module(&modules[0].0), "github.com/!burnt!sushi/toml");
        assert!(parse_go_modules("").is_err());
    }

    #[test]
    fn web_imports() {
        let source = "import { a } from 'svelte';\nimport x from \"@lucide/svelte/icons/x\";\n\
                      const p = await import('prettier/standalone');\nimport '#lib/a.ts';\n\
                      import y from './y.ts'; @import 'tailwindcss';";
        let found: Vec<String> = imports(source).into_iter().filter_map(package_of).collect();
        assert!(found.contains(&"svelte".into()));
        assert!(found.contains(&"@lucide/svelte".into()));
        assert!(found.contains(&"prettier".into()));
        assert!(found.contains(&"tailwindcss".into()));
        assert_eq!(found.len(), 4, "{found:?}");
    }

    #[test]
    fn texts_are_shared_and_a_package_without_any_license_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let component = |name: &str, license: Option<&str>| {
            let d = dir.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            Component {
                kind: Kind::Go,
                name: name.into(),
                version: "v1".into(),
                license: license.map(str::to_owned),
                dir: d,
            }
        };
        let (a, b) = (component("a", None), component("b", None));
        for c in [&a, &b] {
            std::fs::write(c.dir.join("LICENSE.md"), "the same text\r\n").unwrap();
        }
        let declared = component("c", Some("MIT"));
        let out = licenses(&[a.clone(), b, declared]).unwrap();
        assert_eq!(out.matches("the same text").count(), 1);
        assert!(out.contains("a v1\nb v1\n"));
        assert!(out.contains("c v1: MIT"));
        assert!(licenses(&[component("d", None)]).is_err());
        std::fs::remove_dir_all(&a.dir).unwrap();
        assert!(licenses(&[a]).is_err(), "not downloaded");
    }

    #[test]
    fn package_urls() {
        let c = Component {
            kind: Kind::Npm,
            name: "@codemirror/view".into(),
            version: "6.1.0".into(),
            license: Some("MIT".into()),
            dir: PathBuf::new(),
        };
        assert_eq!(c.purl(), "pkg:npm/%40codemirror/view@6.1.0");
        let bom = sbom("0.2.0", &[c]);
        assert_eq!(bom["components"][0]["licenses"][0]["expression"], "MIT");
        assert_eq!(bom["metadata"]["component"]["version"], "0.2.0");
    }
}
