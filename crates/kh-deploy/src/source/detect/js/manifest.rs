//! `package.json`, as far as a build needs it.

use serde_json::Value;

use crate::source::tree::{Tree, Unread, join};

/// Large monorepos have manifests of some hundred KiB.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct Manifest(Value);

impl Manifest {
    /// The folder's manifest, or `None` if it has none.
    pub(crate) fn read(tree: Tree<'_>, folder: &str) -> Result<Option<Self>, String> {
        let path = join(folder, "package.json");
        let text = match tree.text(&path, MAX_BYTES) {
            Ok(text) => text,
            Err(Unread::Missing) => return Ok(None),
            Err(Unread::Link) => return Err(format!("{path} is a symbolic link")),
            Err(Unread::TooLarge | Unread::NotText) => {
                return Err(format!("{path} is not a text file of a sensible size"));
            }
        };
        let json: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{path} is not valid JSON: {e}"))?;
        if !json.is_object() {
            return Err(format!("{path} is not a JSON object"));
        }
        Ok(Some(Self(json)))
    }

    /// A text field, such as `engines.node`.
    pub(crate) fn text(&self, path: &[&str]) -> Option<&str> {
        path.iter()
            .try_fold(&self.0, |v, key| v.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn script(&self, name: &str) -> Option<&str> {
        self.text(&["scripts", name])
    }

    /// Every script with its name.
    pub(crate) fn scripts(&self) -> impl Iterator<Item = (&str, &str)> {
        let scripts = self.0.get("scripts").and_then(Value::as_object);
        scripts
            .into_iter()
            .flatten()
            .filter_map(|(name, text)| Some((name.as_str(), text.as_str()?)))
    }

    /// Whether the project asks for `package`, for running or for building.
    pub(crate) fn has(&self, package: &str) -> bool {
        ["dependencies", "devDependencies"]
            .iter()
            .any(|group| self.0.get(group).is_some_and(|g| g.get(package).is_some()))
    }

    /// Names of the packages an install brings in.
    pub(crate) fn uses(&self) -> impl Iterator<Item = &str> {
        ["dependencies", "devDependencies", "optionalDependencies"]
            .iter()
            .filter_map(|group| self.0.get(group)?.as_object())
            .flat_map(|group| group.keys().map(String::as_str))
    }

    /// Whether packages come from other folders or files of the repository.
    pub(crate) fn uses_local_files(&self) -> bool {
        ["dependencies", "devDependencies", "optionalDependencies"]
            .iter()
            .filter_map(|group| self.0.get(group)?.as_object())
            .flat_map(|group| group.values())
            .filter_map(Value::as_str)
            .any(|spec| {
                ["file:", "link:", "portal:", "./", "../"]
                    .iter()
                    .any(|local| spec.starts_with(local))
            })
    }

    pub(crate) fn has_workspaces(&self) -> bool {
        self.0.get("workspaces").is_some()
    }

    /// The manifest as an install needs it. Without its scripts, a change
    /// to one does not make every deploy install the dependencies again,
    /// and none runs before the files it works on are there.
    pub(crate) fn without_scripts(&self) -> Vec<u8> {
        let mut json = self.0.clone();
        if let Some(object) = json.as_object_mut() {
            object.remove("scripts");
        }
        json.to_string().into_bytes()
    }
}

#[cfg(test)]
impl Manifest {
    pub(crate) fn of(json: Value) -> Self {
        Self(json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fields() {
        let m = Manifest::of(json!({
            "scripts": {"build": " vite build ", "start": "", "odd": 3},
            "devDependencies": {"vite": "^8"},
            "optionalDependencies": {"x": "1"},
            "engines": {"node": ">=22"}
        }));
        assert_eq!(m.script("build"), Some("vite build"));
        assert_eq!(m.script("start"), None);
        assert_eq!(m.scripts().count(), 2);
        assert_eq!(m.text(&["engines", "node"]), Some(">=22"));
        assert_eq!(m.text(&["engines", "node", "x"]), None);
        assert!(m.has("vite") && !m.has("x") && !m.uses_local_files());
        let local = Manifest::of(json!({"dependencies": {"ui": "file:../ui"}}));
        assert!(local.uses_local_files());
        let bare: Value = serde_json::from_slice(&m.without_scripts()).unwrap();
        assert_eq!(
            bare,
            json!({
                "devDependencies": {"vite": "^8"},
                "optionalDependencies": {"x": "1"},
                "engines": {"node": ">=22"}
            })
        );
    }

    #[test]
    fn odd_files_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let tree = Tree::new(dir.path());
        assert!(Manifest::read(tree, "").unwrap().is_none());
        let write = |text: &str| std::fs::write(dir.path().join("package.json"), text).unwrap();
        write("\u{feff}{\"name\": \"a\"}");
        assert!(Manifest::read(tree, "").unwrap().is_some());
        write("{ nope");
        assert!(Manifest::read(tree, "").unwrap_err().contains("JSON"));
        write("[]");
        assert!(Manifest::read(tree, "").unwrap_err().contains("object"));
    }
}
