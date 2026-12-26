//! A small, deterministic tar writer for build contexts.
//!
//! Only what a build context needs: directories and regular files, owned
//! by root, with a fixed timestamp. Symbolic links, devices and anything
//! else are skipped rather than followed, so a repository cannot make the
//! context include a file from outside its own tree. Names longer than
//! the ustar fields go into a PAX `path` record.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const BLOCK: usize = 512;

/// What the packer did, for the build log.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Packed {
    pub files: u64,
    pub bytes: u64,
    pub skipped_links: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum PackError {
    #[error("the source is larger than {max} bytes")]
    TooLarge { max: u64 },
    #[error("the source has more than {max} files")]
    TooManyFiles { max: u64 },
    #[error("a file name is not valid UTF-8")]
    BadName,
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// Which entries of the source tree go into the context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Everything but `.git`.
    Repository,
    /// The same without installed packages, such as `node_modules`: the
    /// build installs its own, and those from a laptop may hold programs
    /// for another system.
    Packages,
    /// No dotfiles at all, except `.well-known`: a static site serves every
    /// file it is given, and `.env` or `.htpasswd` must not become public.
    StaticSite,
}

impl Filter {
    /// Whether an entry goes in; `top` is the first level of the tree, the
    /// only one where `.git` is Git's.
    fn keeps(self, name: &str, top: bool) -> bool {
        match self {
            Filter::Repository => !(top && name == ".git"),
            Filter::Packages => {
                !(top && name == ".git")
                    && !matches!(name, "node_modules" | ".venv" | "__pycache__")
            }
            Filter::StaticSite => !name.starts_with('.') || name == ".well-known",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_files: u64,
}

pub struct Packer<W: Write> {
    out: W,
    limits: Limits,
    filter: Filter,
    packed: Packed,
}

impl<W: Write> std::fmt::Debug for Packer<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Packer")
            .field("filter", &self.filter)
            .field("packed", &self.packed)
            .finish_non_exhaustive()
    }
}

impl<W: Write> Packer<W> {
    pub fn new(out: W, filter: Filter, limits: Limits) -> Self {
        Self {
            out,
            limits,
            filter,
            packed: Packed::default(),
        }
    }

    /// Adds the tree under `root` (not `root` itself).
    pub fn add_tree(&mut self, root: &Path) -> Result<(), PackError> {
        self.walk(root, "", true)
    }

    /// Adds the tree under `root` as the folder `name`.
    pub fn add_folder(&mut self, name: &str, root: &Path) -> Result<(), PackError> {
        self.count_file(0)?;
        let prefix = format!("{name}/");
        self.header(&prefix, b'5', 0o755, 0)?;
        self.walk(root, &prefix, true)
    }

    /// Adds one generated file, such as a Dockerfile.
    pub fn add_bytes(&mut self, name: &str, data: &[u8], mode: u32) -> Result<(), PackError> {
        self.count_file(data.len() as u64)?;
        self.header(name, b'0', mode, data.len() as u64)?;
        self.write(data)?;
        self.pad(data.len() as u64)
    }

    /// Writes the end-of-archive marker and returns the counts.
    pub fn finish(mut self) -> Result<(Packed, W), PackError> {
        self.write(&[0u8; BLOCK * 2])?;
        self.out.flush()?;
        Ok((self.packed, self.out))
    }

    fn walk(&mut self, dir: &Path, prefix: &str, top: bool) -> Result<(), PackError> {
        let mut entries: Vec<(String, fs::DirEntry)> = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| PackError::BadName)?;
            if self.filter.keeps(&name, top) {
                entries.push((name, entry));
            }
        }
        // Sorted, so the same tree always gives the same archive.
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, entry) in entries {
            let path = format!("{prefix}{name}");
            // file_type() does not follow symlinks.
            let ft = entry.file_type()?;
            if ft.is_dir() {
                self.count_file(0)?;
                self.header(&format!("{path}/"), b'5', 0o755, 0)?;
                self.walk(&entry.path(), &format!("{path}/"), false)?;
            } else if ft.is_file() {
                let meta = entry.metadata()?;
                let mode = if meta.permissions().mode() & 0o111 != 0 {
                    0o755
                } else {
                    0o644
                };
                self.add_file(&path, &entry.path(), meta.len(), mode)?;
            } else {
                self.packed.skipped_links += 1;
            }
        }
        Ok(())
    }

    fn add_file(&mut self, name: &str, path: &Path, len: u64, mode: u32) -> Result<(), PackError> {
        self.count_file(len)?;
        self.header(name, b'0', mode, len)?;
        let mut file = fs::File::open(path)?;
        let copied = io::copy(&mut (&mut file).take(len), &mut self.out)?;
        if copied != len {
            // The file shrank while we read it; the header already
            // promised `len` bytes.
            return Err(io::Error::other(format!("{name} changed while it was read")).into());
        }
        self.pad(len)
    }

    fn count_file(&mut self, len: u64) -> Result<(), PackError> {
        self.packed.files += 1;
        self.packed.bytes += len;
        if self.packed.files > self.limits.max_files {
            return Err(PackError::TooManyFiles {
                max: self.limits.max_files,
            });
        }
        if self.packed.bytes > self.limits.max_bytes {
            return Err(PackError::TooLarge {
                max: self.limits.max_bytes,
            });
        }
        Ok(())
    }

    fn header(&mut self, name: &str, kind: u8, mode: u32, size: u64) -> Result<(), PackError> {
        let (prefix, short) = split_name(name);
        if short.is_none() {
            let record = pax_record("path", name);
            let mut h = ustar_header("pax", b'x', 0o644, record.len() as u64, "");
            checksum(&mut h);
            self.write(&h)?;
            self.write(record.as_bytes())?;
            self.pad(record.len() as u64)?;
        }
        let shown = short.unwrap_or_else(|| truncate(name, 100));
        let mut h = ustar_header(shown, kind, mode, size, prefix.unwrap_or(""));
        checksum(&mut h);
        self.write(&h)
    }

    fn pad(&mut self, len: u64) -> Result<(), PackError> {
        let rem = (len % BLOCK as u64) as usize;
        if rem != 0 {
            self.write(&[0u8; BLOCK][..BLOCK - rem])?;
        }
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<(), PackError> {
        self.out.write_all(data)?;
        Ok(())
    }
}

/// Splits a name into the ustar `prefix` and `name` fields, or `None` for
/// the name when it does not fit (a PAX record carries it instead).
fn split_name(name: &str) -> (Option<&str>, Option<&str>) {
    if name.len() <= 100 {
        return (None, Some(name));
    }
    // The prefix ends at a '/', which the split drops.
    let bytes = name.as_bytes();
    for (i, b) in bytes.iter().enumerate().rev() {
        if *b == b'/' && i <= 155 && name.len() - i - 1 <= 100 && i > 0 {
            return (Some(&name[..i]), Some(&name[i + 1..]));
        }
    }
    (None, None)
}

fn truncate(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn pax_record(key: &str, value: &str) -> String {
    // "<len> <key>=<value>\n", where <len> counts itself.
    let body = format!(" {key}={value}\n");
    let mut len = body.len() + 1;
    loop {
        let total = len.to_string().len() + body.len();
        if total == len {
            return format!("{len}{body}");
        }
        len = total;
    }
}

fn ustar_header(name: &str, kind: u8, mode: u32, size: u64, prefix: &str) -> [u8; BLOCK] {
    let mut h = [0u8; BLOCK];
    put(&mut h[0..100], name.as_bytes());
    put(&mut h[100..108], format!("{mode:07o}\0").as_bytes());
    put(&mut h[108..116], b"0000000\0"); // uid
    put(&mut h[116..124], b"0000000\0"); // gid
    put(&mut h[124..136], format!("{size:011o}\0").as_bytes());
    put(&mut h[136..148], b"00000000000\0"); // mtime: fixed
    h[156] = kind;
    put(&mut h[257..263], b"ustar\0");
    put(&mut h[263..265], b"00");
    put(&mut h[265..269], b"root");
    put(&mut h[297..301], b"root");
    put(&mut h[345..500], prefix.as_bytes());
    h
}

fn put(field: &mut [u8], value: &[u8]) {
    let n = value.len().min(field.len());
    field[..n].copy_from_slice(&value[..n]);
}

fn checksum(h: &mut [u8; BLOCK]) {
    h[148..156].fill(b' ');
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    put(&mut h[148..156], format!("{sum:06o}\0 ").as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        max_bytes: 1 << 20,
        max_files: 1000,
    };

    /// Lists (name, kind, size, mode) from a tar, honouring PAX paths.
    fn list(tar: &[u8]) -> Vec<(String, u8, u64, u32)> {
        let mut out = Vec::new();
        let mut i = 0;
        let mut pax_path = None;
        while i + BLOCK <= tar.len() {
            let h = &tar[i..i + BLOCK];
            if h.iter().all(|b| *b == 0) {
                break;
            }
            let field = |r: std::ops::Range<usize>| {
                String::from_utf8(h[r].iter().take_while(|b| **b != 0).copied().collect()).unwrap()
            };
            let size = u64::from_str_radix(field(124..135).trim(), 8).unwrap();
            let mode = u32::from_str_radix(field(100..107).trim(), 8).unwrap();
            // Checksum must match.
            let mut copy = [0u8; BLOCK];
            copy.copy_from_slice(h);
            copy[148..156].fill(b' ');
            let sum: u32 = copy.iter().map(|b| u32::from(*b)).sum();
            assert_eq!(u32::from_str_radix(field(148..154).trim(), 8).unwrap(), sum);
            let data = &tar[i + BLOCK..i + BLOCK + size as usize];
            let kind = h[156];
            if kind == b'x' {
                let rec = String::from_utf8(data.to_vec()).unwrap();
                pax_path = Some(rec.split_once("path=").unwrap().1.trim_end().to_owned());
            } else {
                let prefix = field(345..500);
                let name = pax_path.take().unwrap_or_else(|| {
                    if prefix.is_empty() {
                        field(0..100)
                    } else {
                        format!("{prefix}/{}", field(0..100))
                    }
                });
                out.push((name, kind, size, mode));
            }
            i += BLOCK + (size as usize).div_ceil(BLOCK) * BLOCK;
        }
        out
    }

    fn pack(root: &Path, filter: Filter, limits: Limits) -> Result<(Packed, Vec<u8>), PackError> {
        let mut p = Packer::new(Vec::new(), filter, limits);
        p.add_tree(root)?;
        p.finish()
    }

    #[test]
    fn packs_files_and_dirs_without_git_or_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".git/objects")).unwrap();
        fs::write(root.join(".git/config"), "secret").unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(root.join("Dockerfile"), "FROM scratch").unwrap();
        fs::write(root.join(".dockerignore"), "target").unwrap();
        fs::write(root.join("run.sh"), "#!/bin/sh").unwrap();
        fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("passwd")).unwrap();
        std::os::unix::fs::symlink("/etc", root.join("src/etc")).unwrap();
        let (packed, tar) = pack(root, Filter::Repository, LIMITS).unwrap();
        let names: Vec<_> = list(&tar).into_iter().map(|e| (e.0, e.1, e.3)).collect();
        assert_eq!(
            names,
            vec![
                (".dockerignore".into(), b'0', 0o644),
                ("Dockerfile".into(), b'0', 0o644),
                ("run.sh".into(), b'0', 0o755),
                ("src/".into(), b'5', 0o755),
                ("src/main.rs".into(), b'0', 0o644),
            ]
        );
        assert_eq!(packed.skipped_links, 2);
        assert_eq!(tar.len() % BLOCK, 0);
        // Deterministic.
        assert_eq!(pack(root, Filter::Repository, LIMITS).unwrap().1, tar);
    }

    #[test]
    fn static_sites_drop_dotfiles_but_keep_well_known() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("index.html"), "hi").unwrap();
        fs::write(root.join(".env"), "KEY=1").unwrap();
        fs::create_dir_all(root.join("admin/.secret")).unwrap();
        fs::write(root.join("admin/.htpasswd"), "x").unwrap();
        fs::write(root.join("admin/.secret/a"), "x").unwrap();
        fs::create_dir(root.join(".well-known")).unwrap();
        fs::write(root.join(".well-known/security.txt"), "x").unwrap();
        let (_, tar) = pack(root, Filter::StaticSite, LIMITS).unwrap();
        let names: Vec<_> = list(&tar).into_iter().map(|e| e.0).collect();
        assert_eq!(
            names,
            vec![
                ".well-known/",
                ".well-known/security.txt",
                "admin/",
                "index.html"
            ]
        );
    }

    #[test]
    fn long_names_use_prefix_or_pax() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let deep = format!("{}/{}", "a".repeat(120), "b".repeat(90));
        fs::create_dir_all(root.join(&deep)).unwrap();
        let long_file = "c".repeat(200);
        fs::write(root.join(&deep).join(&long_file), "x").unwrap();
        let (_, tar) = pack(root, Filter::Repository, LIMITS).unwrap();
        let names: Vec<_> = list(&tar).into_iter().map(|e| e.0).collect();
        assert!(names.contains(&format!("{deep}/")), "{names:?}");
        assert!(names.contains(&format!("{deep}/{long_file}")), "{names:?}");
    }

    #[test]
    fn size_and_count_are_capped() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("big"), vec![0u8; 2048]).unwrap();
        let small = Limits {
            max_bytes: 1024,
            max_files: 10,
        };
        assert!(matches!(
            pack(dir.path(), Filter::Repository, small),
            Err(PackError::TooLarge { .. })
        ));
        for i in 0..5 {
            fs::write(dir.path().join(format!("f{i}")), "").unwrap();
        }
        let few = Limits {
            max_bytes: 1 << 20,
            max_files: 3,
        };
        assert!(matches!(
            pack(dir.path(), Filter::Repository, few),
            Err(PackError::TooManyFiles { .. })
        ));
    }

    /// GNU tar (on every CI runner and most hosts) reads the archive the
    /// same way, long names included.
    #[test]
    fn gnu_tar_agrees() {
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let deep = format!("{}/{}", "a".repeat(120), "b".repeat(90));
        fs::create_dir_all(root.join(&deep)).unwrap();
        fs::write(root.join(&deep).join("c".repeat(200)), "x").unwrap();
        fs::write(root.join("plain.txt"), "hello").unwrap();
        let (_, tar) = pack(root, Filter::Repository, LIMITS).unwrap();
        let Ok(mut child) = Command::new("tar")
            .args(["-tf", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        else {
            return; // no tar on this machine
        };
        child.stdin.take().unwrap().write_all(&tar).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let listed: Vec<String> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        let ours: Vec<String> = list(&tar).into_iter().map(|e| e.0).collect();
        assert_eq!(listed, ours);
    }

    #[test]
    fn pax_record_length_counts_itself() {
        let r = pax_record("path", "x");
        assert_eq!(r, "9 path=x\n");
        let r = pax_record("path", &"y".repeat(95));
        assert_eq!(
            r.len(),
            r.split_once(' ').unwrap().0.parse::<usize>().unwrap()
        );
    }
}
