//! Reading a checkout without leaving it.
//!
//! A repository is untrusted: `config -> /etc` in it must not make the
//! panel read a file outside, so nothing here follows a symbolic link.

use std::fs::{self, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Largest manifest or settings file that is read as text.
pub(crate) const MAX_TEXT_BYTES: u64 = 1024 * 1024;

/// Why a file was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    Missing,
    Link,
    TooLarge,
    NotText,
}

/// A checkout, or a folder in it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tree<'a> {
    root: &'a Path,
}

/// `name` in `folder`, where the top folder is empty.
pub(crate) fn join(folder: &str, name: &str) -> String {
    match (folder, name) {
        ("", n) => n.to_owned(),
        (f, "") => f.to_owned(),
        (f, n) => format!("{f}/{n}"),
    }
}

impl<'a> Tree<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self { root }
    }

    /// Walks to `rel` one component at a time, so a link on the way counts.
    fn find(&self, rel: &str) -> Result<(PathBuf, Metadata), Unread> {
        let mut path = self.root.to_path_buf();
        let mut meta = fs::symlink_metadata(&path).map_err(|_| Unread::Missing)?;
        for component in rel.split('/').filter(|c| !c.is_empty()) {
            if component == ".." {
                return Err(Unread::Missing);
            }
            path.push(component);
            meta = fs::symlink_metadata(&path).map_err(|_| Unread::Missing)?;
            if meta.file_type().is_symlink() {
                return Err(Unread::Link);
            }
        }
        Ok((path, meta))
    }

    pub(crate) fn bytes(&self, rel: &str, max: u64) -> Result<Vec<u8>, Unread> {
        let (path, meta) = self.find(rel)?;
        if !meta.is_file() {
            return Err(Unread::Missing);
        }
        if meta.len() > max {
            return Err(Unread::TooLarge);
        }
        let mut out = Vec::new();
        fs::File::open(&path)
            .and_then(|f| f.take(max).read_to_end(&mut out))
            .map_err(|_| Unread::Missing)?;
        Ok(out)
    }

    pub(crate) fn text(&self, rel: &str, max: u64) -> Result<String, Unread> {
        String::from_utf8(self.bytes(rel, max)?).map_err(|_| Unread::NotText)
    }

    /// The text of a small file, if there is one to read.
    pub(crate) fn small(&self, rel: &str) -> Option<String> {
        self.text(rel, MAX_TEXT_BYTES).ok()
    }

    pub(crate) fn is_file(&self, rel: &str) -> bool {
        self.find(rel).is_ok_and(|(_, meta)| meta.is_file())
    }

    pub(crate) fn is_dir(&self, rel: &str) -> bool {
        self.find(rel).is_ok_and(|(_, meta)| meta.is_dir())
    }

    /// Names in a folder, sorted, each with whether it is a folder. Links
    /// and names that are not UTF-8 are left out.
    pub(crate) fn list(&self, rel: &str) -> Vec<(String, bool)> {
        let Ok((path, _)) = self.find(rel) else {
            return Vec::new();
        };
        let mut out: Vec<(String, bool)> = fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let kind = e.file_type().ok()?;
                let name = e.file_name().into_string().ok()?;
                (kind.is_dir() || kind.is_file()).then_some((name, kind.is_dir()))
            })
            .collect();
        out.sort();
        out
    }

    /// Paths of the files below `folder`, seen from there, whose name is
    /// wanted. Leaves out folders that hold what was installed or hidden.
    pub(crate) fn files_below(&self, folder: &str, wanted: impl Fn(&str) -> bool) -> Vec<String> {
        const MAX_DEPTH: usize = 6;
        const MAX_FILES: usize = 2000;
        const SKIPPED: [&str; 5] = ["node_modules", "vendor", "venv", "testdata", "__pycache__"];
        let mut out = Vec::new();
        let mut open = vec![(String::new(), 0)];
        while let Some((at, depth)) = open.pop() {
            for (name, is_dir) in self.list(&join(folder, &at)) {
                let path = join(&at, &name);
                if !is_dir {
                    if wanted(&name) {
                        out.push(path);
                    }
                } else if depth < MAX_DEPTH
                    && !name.starts_with('.')
                    && !SKIPPED.contains(&name.as_str())
                {
                    open.push((path, depth + 1));
                }
            }
            if out.len() >= MAX_FILES {
                break;
            }
        }
        out.sort_by_key(|path| (path.matches('/').count(), path.clone()));
        out.truncate(MAX_FILES);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_outside_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/f"), "text").unwrap();
        fs::write(root.join("a/raw"), [0xff, 0xfe]).unwrap();
        std::os::unix::fs::symlink("/etc", root.join("etc")).unwrap();
        std::os::unix::fs::symlink("b/f", root.join("a/link")).unwrap();
        let t = Tree::new(root);
        assert_eq!(t.text("a/b/f", 10).unwrap(), "text");
        assert_eq!(t.text("a/b/f", 3), Err(Unread::TooLarge));
        assert_eq!(t.text("a/raw", 10), Err(Unread::NotText));
        assert_eq!(t.text("etc/passwd", 1 << 20), Err(Unread::Link));
        assert_eq!(t.text("a/link", 10), Err(Unread::Link));
        assert_eq!(t.text("../x", 10), Err(Unread::Missing));
        assert_eq!(t.text("a", 10), Err(Unread::Missing));
        assert!(t.is_file("a/b/f") && t.is_dir("a/b") && t.is_dir(""));
        assert!(!t.is_file("a/link") && !t.is_dir("etc"));
        let names = |rel| t.list(rel).into_iter().map(|e| e.0).collect::<Vec<_>>();
        assert_eq!(names("a"), ["b", "raw"]);
        assert_eq!(names(""), ["a"]);
        assert!(names("etc").is_empty() && names("nope").is_empty());
    }

    #[test]
    fn joining() {
        assert_eq!(join("", "a"), "a");
        assert_eq!(join("x/y", "a"), "x/y/a");
        assert_eq!(join("x", ""), "x");
    }
}
