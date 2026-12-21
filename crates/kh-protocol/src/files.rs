//! Files inside one app volume (ADR-0017). A request names the app and a
//! path below that app's `data/` directory; nothing else on the host can
//! be expressed.

use serde::{Deserialize, Serialize};

use crate::AppName;

/// Path relative to the volume's `data/` directory, such as
/// `uploads/2026/photo 1.jpg`. The empty path is the directory itself.
/// Names may be any readable UTF-8 text; `.`, `..`, empty components,
/// control characters and text-direction marks are refused.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct VolumePath(String);

impl VolumePath {
    pub const MAX_LEN: usize = 1024;
    pub const MAX_NAME: usize = 255;
    pub const MAX_DEPTH: usize = 32;

    pub fn root() -> Self {
        Self(String::new())
    }

    /// Whether `name` can be one component of a path.
    pub fn is_name(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= Self::MAX_NAME
            && name != "."
            && name != ".."
            && !name.chars().any(|c| {
                c == '/'
                    || c.is_control()
                    // Marks that make a name look like another one.
                    || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}')
            })
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let ok = raw.is_empty()
            || (raw.len() <= Self::MAX_LEN
                && raw.split('/').count() <= Self::MAX_DEPTH
                && raw.split('/').all(Self::is_name));
        if ok {
            Ok(Self(raw.to_owned()))
        } else {
            Err(format!("invalid path in the volume {raw:?}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The directory part and the last name; `None` for the root.
    pub fn split_last(&self) -> Option<(&str, &str)> {
        if self.is_root() {
            return None;
        }
        Some(self.0.rsplit_once('/').unwrap_or(("", &self.0)))
    }
}

impl TryFrom<String> for VolumePath {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<VolumePath> for String {
    fn from(value: VolumePath) -> Self {
        value.0
    }
}

/// Changes whenever the file is replaced or written to. Opaque to the panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FileVersion(String);

impl FileVersion {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let ok =
            (1..=100).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_digit() || b == b'-');
        if ok {
            Ok(Self(raw.to_owned()))
        } else {
            Err("invalid file version".into())
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for FileVersion {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<FileVersion> for String {
    fn from(value: FileVersion) -> Self {
        value.0
    }
}

/// Bytes of a file, sent as lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HexBytes(pub Vec<u8>);

impl TryFrom<String> for HexBytes {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        fn digit(b: u8) -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                _ => None,
            }
        }
        let (pairs, rest) = value.as_bytes().as_chunks::<2>();
        if !rest.is_empty() {
            return Err("odd number of hex digits".into());
        }
        pairs
            .iter()
            .map(|[a, b]| Some((digit(*a)? << 4) | digit(*b)?))
            .collect::<Option<Vec<u8>>>()
            .map(Self)
            .ok_or_else(|| "invalid hex digit".into())
    }
}

impl From<HexBytes> for String {
    fn from(value: HexBytes) -> Self {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        value
            .0
            .iter()
            .flat_map(|b| [b >> 4, b & 15])
            .map(|n| char::from(DIGITS[usize::from(n)]))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListDir {
    pub app: AppName,
    pub path: VolumePath,
    /// Entries to skip, for the next page of a large directory.
    pub offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadFile {
    pub app: AppName,
    pub path: VolumePath,
    pub offset: u64,
}

impl ReadFile {
    /// Most bytes in one answer: as hex they still fit a frame.
    pub const CHUNK: usize = 28 * 1024;
}

/// What `volume.write_file` may do to a file that is already there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum WriteMode {
    /// Refuse if anything has that name.
    Create,
    /// Replace a regular file, or create it.
    Replace,
    /// Replace exactly this version, so an edit never undoes a change the
    /// app made in the meantime.
    Update { version: FileVersion },
}

/// Copies a file the panel left at `<upload dir>/<upload>.bin` into the
/// volume. The request does not name that file: the helper derives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteFile {
    pub app: AppName,
    pub path: VolumePath,
    pub upload: u64,
    pub write: WriteMode,
}

impl WriteFile {
    /// Largest file the helper copies.
    pub const MAX_BYTES: u64 = 100 * 1024 * 1024;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MakeDir {
    pub app: AppName,
    pub path: VolumePath,
}

/// Never replaces an existing `to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenamePath {
    pub app: AppName,
    pub from: VolumePath,
    pub to: VolumePath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemovePath {
    pub app: AppName,
    pub path: VolumePath,
    /// Needed to remove a directory that is not empty.
    pub recursive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    File,
    Dir,
    /// Listed, but never followed.
    Symlink,
    /// A socket, pipe or device.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub name: String,
    pub kind: FileKind,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub modified: i64,
}

impl FileEntry {
    pub const MAX_PER_ANSWER: usize = 500;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_paths_stay_below_the_volume() {
        for ok in ["", "a", "a/b.txt", "photo 1 (é).jpg", "-rf", "...", ".env"] {
            assert!(VolumePath::parse(ok).is_ok(), "{ok:?}");
        }
        let deep = vec!["a"; VolumePath::MAX_DEPTH + 1].join("/");
        let name = "x".repeat(VolumePath::MAX_NAME + 1);
        let long = vec!["y".repeat(200); 6].join("/");
        for bad in [
            "/",
            "/etc",
            "..",
            "a/..",
            "a/../b",
            "./a",
            "a//b",
            "a/",
            "a\nb",
            "a\0b",
            "a\u{202e}b",
            &deep,
            &name,
            &long,
        ] {
            assert!(VolumePath::parse(bad).is_err(), "{bad:?}");
        }
        assert!(serde_json::from_str::<VolumePath>("\"../x\"").is_err());
        let p = VolumePath::parse("a/b/c").unwrap();
        assert_eq!(p.split_last(), Some(("a/b", "c")));
        assert_eq!(
            VolumePath::parse("c").unwrap().split_last(),
            Some(("", "c"))
        );
        assert_eq!(VolumePath::root().split_last(), None);
    }

    #[test]
    fn bytes_round_trip_as_hex_and_a_full_chunk_fits_a_frame() {
        let all = HexBytes((0..=255).collect());
        let json = serde_json::to_string(&all).unwrap();
        assert_eq!(serde_json::from_str::<HexBytes>(&json).unwrap(), all);
        for bad in ["\"0\"", "\"0G\"", "\"AB\"", "\"é\""] {
            assert!(serde_json::from_str::<HexBytes>(bad).is_err(), "{bad}");
        }
        let answer = crate::Response::ok(
            u64::MAX,
            crate::OkDetail::FileChunk {
                data: HexBytes(vec![0xff; ReadFile::CHUNK]),
                size: u64::MAX,
                version: FileVersion::parse(&"9".repeat(100)).unwrap(),
            },
        );
        assert!(crate::encode_frame(&answer).is_ok());
    }

    #[test]
    fn versions_are_plain_numbers() {
        assert!(FileVersion::parse("12-34-56").is_ok());
        for bad in ["", "abc", "1 2", &"1".repeat(101)] {
            assert!(FileVersion::parse(bad).is_err(), "{bad:?}");
        }
    }
}
