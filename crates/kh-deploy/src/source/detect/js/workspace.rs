//! Repositories with several packages that are installed together.

use std::collections::BTreeMap;

use kh_core::source::check_repo_path;

use super::manager;
use super::manifest::Manifest;
use crate::source::tree::{Tree, join};

/// Manifests by folder, the one at the root under "".
pub(super) type Members = BTreeMap<String, Manifest>;

/// Whether a folder holds other packages that are installed together.
pub(super) fn is_workspace(tree: Tree<'_>, folder: &str) -> Result<bool, String> {
    Ok(tree.is_file(&join(folder, "pnpm-workspace.yaml"))
        || Manifest::read(tree, folder)?.is_some_and(|m| m.has_workspaces()))
}

/// The folder whose lock file counts for `folder`: its own, or that of the
/// workspace above it.
pub(super) fn install_root(tree: Tree<'_>, folder: &str) -> Result<String, String> {
    if manager::has_lock(tree, folder) {
        return Ok(folder.to_owned());
    }
    let mut above = folder;
    while !above.is_empty() {
        above = above.rsplit_once('/').map_or("", |(parent, _)| parent);
        if is_workspace(tree, above)? {
            return Ok(above.to_owned());
        }
    }
    Ok(folder.to_owned())
}

/// The manifests below `root`, by folder. Which of them a workspace counts
/// in is up to the package manager; one too many does no harm.
pub(super) fn members(tree: Tree<'_>, root: &str) -> Result<Members, String> {
    const MAX_DEPTH: usize = 6;
    const MAX_MEMBERS: usize = 2000;
    let mut out = BTreeMap::new();
    let mut open = vec![(String::new(), 0)];
    while let Some((folder, depth)) = open.pop() {
        if let Some(m) = Manifest::read(tree, &join(root, &folder))? {
            out.insert(folder.clone(), m);
        }
        if out.len() > MAX_MEMBERS {
            return Err(format!(
                "the workspace has more than {MAX_MEMBERS} packages"
            ));
        }
        if depth == MAX_DEPTH {
            continue;
        }
        let below = tree.list(&join(root, &folder));
        open.extend(
            below
                .into_iter()
                .filter(|(name, is_dir)| {
                    *is_dir && !name.starts_with('.') && name != "node_modules"
                })
                .map(|(name, _)| (join(&folder, &name), depth + 1)),
        );
    }
    Ok(out)
}

/// The repository holds several packages and nothing says which.
pub(super) fn which_app(members: &Members) -> String {
    const MAX_SHOWN: usize = 6;
    let mut apps: Vec<&str> = members
        .iter()
        .filter(|(folder, m)| !folder.is_empty() && m.script("start").is_some())
        .map(|(folder, _)| folder.as_str())
        .filter(|f| check_repo_path(f).is_ok())
        .collect();
    let more = if apps.len() > MAX_SHOWN { ", …" } else { "" };
    apps.truncate(MAX_SHOWN);
    let found = match apps.is_empty() {
        true => String::new(),
        false => format!(" (found: {}{more})", apps.join(", ")),
    };
    format!(
        "this repository holds several packages; enter the folder of the one to deploy in the \
         app's settings{found}"
    )
}

type ByName<'a> = BTreeMap<&'a str, (&'a str, &'a Manifest)>;

/// The packages of the workspace that the app in `inner` uses and that have
/// a build of their own, each after those it uses itself.
pub(super) fn built_first(
    members: &Members,
    inner: &str,
    app: &Manifest,
) -> Result<Vec<String>, String> {
    let mut by_name: ByName<'_> = members
        .iter()
        .filter(|(folder, _)| !folder.is_empty() && *folder != inner)
        .filter_map(|(folder, m)| Some((m.text(&["name"])?, (folder.as_str(), m))))
        .collect();
    let mut out = Vec::new();
    add_used(app, &mut by_name, &mut out)?;
    Ok(out)
}

/// Each package is taken out of `by_name` when it is reached, which also
/// ends a circle.
fn add_used(
    user: &Manifest,
    by_name: &mut ByName<'_>,
    out: &mut Vec<String>,
) -> Result<(), String> {
    for name in user.uses() {
        let Some((folder, used)) = by_name.remove(name) else {
            continue;
        };
        add_used(used, by_name, out)?;
        if used.script("build").is_some() {
            check_repo_path(folder)
                .map_err(|e| format!("the package in {folder:?} cannot be built: {e}"))?;
            out.push(folder.to_owned());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn package(name: &str, uses: &[&str], builds: bool) -> Manifest {
        let uses: serde_json::Map<String, Value> =
            uses.iter().map(|u| ((*u).to_owned(), json!("*"))).collect();
        let scripts = if builds {
            json!({"build": "tsc"})
        } else {
            json!({})
        };
        Manifest::of(json!({"name": name, "dependencies": uses, "scripts": scripts}))
    }

    #[test]
    fn what_an_app_uses_is_built_before_it() {
        let app = package("web", &["a", "b", "react"], true);
        let mut members = Members::from([
            (String::new(), package("top", &["d"], true)),
            ("apps/web".into(), app.clone()),
            ("libs/a".into(), package("a", &[], true)),
            // In a circle with `c`, which has nothing to build.
            ("libs/b".into(), package("b", &["a", "c"], true)),
            ("libs/c".into(), package("c", &["b", "e"], false)),
            ("libs/d".into(), package("d", &[], true)),
            ("libs/e".into(), package("e", &[], true)),
        ]);
        let first = |m: &Members| built_first(m, "apps/web", &app);
        assert_eq!(first(&members).unwrap(), ["libs/a", "libs/e", "libs/b"]);
        members.insert("libs/x y".into(), package("react", &[], true));
        assert!(first(&members).unwrap_err().contains("libs/x y"));
    }
}
