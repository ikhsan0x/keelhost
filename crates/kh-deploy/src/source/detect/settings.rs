//! Small readers for settings files.
//!
//! They look for one value and know nothing else of the format: a file that
//! is written in an unusual way reads as if it did not say anything.

use crate::source::tree::{Tree, join};

/// The first line that is not a comment.
pub(crate) fn first_line(text: &str) -> String {
    let mut lines = text.lines().map(str::trim);
    lines
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or_default()
        .to_owned()
}

/// `nodejs 22.11.0` in `.tool-versions`, `node = "22"` in `mise.toml`.
pub(crate) fn tool_version(tree: Tree<'_>, folders: [&str; 2], names: &[&str]) -> Option<String> {
    let files = [".tool-versions", "mise.toml", ".mise.toml"];
    let mut texts = folders
        .iter()
        .flat_map(|f| files.iter().filter_map(|n| tree.small(&join(f, n))));
    texts.find_map(|text| {
        text.lines().find_map(|line| {
            let (name, version) = line.trim().split_once([' ', '='])?;
            let version = version.trim_matches([' ', '=', '"', '\'']);
            names
                .contains(&name.trim_matches('"'))
                .then(|| version.to_owned())
        })
    })
}

/// Whether a TOML file has the table `[name]`, or one below it.
pub(crate) fn has_table(text: &str, name: &str) -> bool {
    text.lines().filter_map(table).any(|t| {
        t == name
            || t.strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// The string that `key` has in the table `[name]` of a TOML file.
pub(crate) fn value(text: &str, name: &str, key: &str) -> Option<String> {
    let mut here = false;
    for line in text.lines() {
        if let Some(t) = table(line) {
            here = t == name;
            continue;
        }
        let Some((k, v)) = line.split_once('=').filter(|_| here) else {
            continue;
        };
        if k.trim().trim_matches('"') == key {
            let v = v.trim();
            let quote = v.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            return v[1..].split_once(quote).map(|(v, _)| v.to_owned());
        }
    }
    None
}

/// The name in a line such as `[tool.uv]`.
fn table(line: &str) -> Option<&str> {
    let line = line.trim();
    let name = line.strip_prefix('[')?.split_once(']')?.0;
    Some(name.trim_start_matches('[').trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_values() {
        let text = "[project]\nname = \"x\"\nrequires-python = '>=3.12' # ours\n\
                    dependencies = [\"a\"]\n\n[ tool.uv.sources ]\nx = { path = \"x\" }\n\
                    [[tool.uv.index]]\nname = \"y\"\n";
        assert_eq!(value(text, "project", "name").as_deref(), Some("x"));
        assert_eq!(
            value(text, "project", "requires-python").as_deref(),
            Some(">=3.12")
        );
        for (name, key) in [
            ("project", "dependencies"),
            ("project", "nope"),
            ("tool", "name"),
            ("nope", "name"),
        ] {
            assert_eq!(value(text, name, key), None, "{name} {key}");
        }
        for name in [
            "project",
            "tool",
            "tool.uv",
            "tool.uv.sources",
            "tool.uv.index",
        ] {
            assert!(has_table(text, name), "{name}");
        }
        assert!(!has_table(text, "tool.u") && !has_table(text, "build-system"));
        assert_eq!(value("[a]\nb = \"é", "a", "b"), None);
    }
}
