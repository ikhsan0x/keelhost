//! Versions a project asks for, as tags of official images.
//!
//! A repository writes `v22.11.0`, `>=20 <23`, `lts/jod` or `^22`; an image
//! tag is `22` or `22.11.0`. What comes out of here is made of numbers, so
//! nothing else from the repository can end up in an image name.

use std::fmt;

/// One to three numbers: `22`, `22.11` or `22.11.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Version {
    pub(crate) major: u32,
    minor: Option<u32>,
    patch: Option<u32>,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.major)?;
        for part in [self.minor, self.patch].into_iter().flatten() {
            write!(f, ".{part}")?;
        }
        Ok(())
    }
}

impl From<u32> for Version {
    fn from(major: u32) -> Self {
        Self::line(major)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.floor().cmp(&other.floor()))
    }
}

impl Version {
    pub(crate) const fn line(major: u32) -> Self {
        Self {
            major,
            minor: None,
            patch: None,
        }
    }

    /// `3.13`, for languages whose release lines have two numbers.
    pub(crate) const fn pair(major: u32, minor: u32) -> Self {
        Self {
            major,
            minor: Some(minor),
            patch: None,
        }
    }

    /// Only the first two numbers of this.
    pub(crate) const fn to_pair(self) -> Self {
        Self {
            patch: None,
            ..self
        }
    }

    /// The newest release this can stand for.
    fn newest(self) -> [u32; 3] {
        [
            self.major,
            self.minor.unwrap_or(u32::MAX),
            self.patch.unwrap_or(u32::MAX),
        ]
    }

    /// Reads `22`, `v22.11`, `22.x` or `22.11.0`, ignoring build metadata
    /// (`9.1.0+sha512.abc`). A pre-release has no image and is refused.
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim().trim_start_matches(['v', '=']);
        let raw = raw.split_once('+').map_or(raw, |(v, _)| v);
        let mut parts = Vec::new();
        for part in raw.split('.') {
            if matches!(part, "x" | "X" | "*") {
                break;
            }
            if part.is_empty() || part.len() > 5 || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            parts.push(part.parse().ok()?);
        }
        match parts[..] {
            [major] => Some(Self::line(major)),
            [major, minor] => Some(Self {
                minor: Some(minor),
                ..Self::line(major)
            }),
            [major, minor, patch] => Some(Self {
                major,
                minor: Some(minor),
                patch: Some(patch),
            }),
            _ => None,
        }
    }

    /// The lowest full version this stands for.
    fn floor(self) -> [u32; 3] {
        [self.major, self.minor.unwrap_or(0), self.patch.unwrap_or(0)]
    }

    /// The first version after everything this stands for.
    fn ceiling(self) -> [u32; 3] {
        match (self.minor, self.patch) {
            (None, _) => [self.major + 1, 0, 0],
            (Some(m), None) => [self.major, m + 1, 0],
            (Some(m), Some(p)) => [self.major, m, p + 1],
        }
    }
}

/// Finds the version for what a project asks for. An exact version is taken
/// as it is; for a range, the first of `lines` whose newest release is in
/// it. `None` if nothing fits.
pub(crate) fn choose<L: Into<Version>>(
    asked: &str,
    lines: impl IntoIterator<Item = L>,
) -> Option<Version> {
    if let Some(v) = Version::parse(asked) {
        return Some(v);
    }
    let alternatives: Vec<Vec<Comparator>> = asked
        .split("||")
        .map(comparators)
        .collect::<Option<Vec<_>>>()?;
    let line = lines.into_iter().map(Into::into).find(|line: &Version| {
        let mut any = alternatives.iter();
        any.any(|all| all.iter().all(|c| c.holds(line.newest())))
    });
    if line.is_some() {
        return line;
    }
    // `~22.3.1` is below the newest 22, but has an image of its own.
    alternatives.iter().find_map(|all| match all[..] {
        [Comparator { op: Op::Tilde, v }] => Some(Version { patch: None, ..v }),
        _ => None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Any,
    Same,
    Caret,
    Tilde,
    Less,
    AtMost,
    More,
    AtLeast,
    Not,
}

#[derive(Debug, Clone, Copy)]
struct Comparator {
    op: Op,
    v: Version,
}

impl Comparator {
    fn holds(self, x: [u32; 3]) -> bool {
        let (low, high) = (self.v.floor(), self.v.ceiling());
        match self.op {
            Op::Any => true,
            Op::Same => low <= x && x < high,
            Op::Caret => low <= x && x[0] == self.v.major,
            Op::Tilde => {
                low <= x && x[0] == self.v.major && self.v.minor.is_none_or(|minor| x[1] == minor)
            }
            Op::Less => x < low,
            Op::AtMost => x < high,
            Op::More => x >= high,
            Op::AtLeast => x >= low,
            Op::Not => x < low || x >= high,
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        if matches!(raw, "*" | "x" | "X" | "latest") {
            let v = Version::line(0);
            return Some(Self { op: Op::Any, v });
        }
        let ops = [
            (">=", Op::AtLeast),
            ("<=", Op::AtMost),
            ("==", Op::Same),
            ("!=", Op::Not),
            ("~=", Op::Caret),
            ("~>", Op::Tilde),
            (">", Op::More),
            ("<", Op::Less),
            ("^", Op::Caret),
            ("~", Op::Tilde),
            ("", Op::Same),
        ];
        let (rest, op) = ops
            .iter()
            .find_map(|(sign, op)| Some((raw.strip_prefix(sign)?, *op)))?;
        // `>=22.0.0-0` means the same here as without the pre-release.
        let rest = rest.split_once('-').map_or(rest, |(v, _)| v);
        let v = Version::parse(rest)?;
        // Python's `~=3.11.2` keeps the first two numbers, `~=3.11` one.
        let op = match raw.starts_with("~=") && v.patch.is_some() {
            true => Op::Tilde,
            false => op,
        };
        Some(Self { op, v })
    }
}

/// One alternative of a range: everything in it has to hold.
fn comparators(raw: &str) -> Option<Vec<Comparator>> {
    if let Some((from, to)) = raw.split_once(" - ") {
        let low = Comparator::parse(&format!(">={}", from.trim()))?;
        let high = Comparator::parse(&format!("<={}", to.trim()))?;
        return Some(vec![low, high]);
    }
    let mut out = Vec::new();
    let mut sign = String::new();
    for word in raw.split([' ', ',', '\t']).filter(|w| !w.is_empty()) {
        sign.push_str(word);
        // `>= 20` is one comparator.
        if word.ends_with(['<', '>', '=', '^', '~']) {
            continue;
        }
        out.push(Comparator::parse(&sign)?);
        sign.clear();
    }
    (!out.is_empty() && sign.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: [u32; 6] = [26, 24, 22, 20, 18, 16];

    fn tag(asked: &str) -> Option<String> {
        choose(asked, LINES).map(|v| v.to_string())
    }

    #[test]
    fn exact_versions_are_kept() {
        for (asked, want) in [
            ("22", "22"),
            ("v22.11.0", "22.11.0"),
            (" 22.11 ", "22.11"),
            ("=20.1.2", "20.1.2"),
            ("22.x", "22"),
            ("22.11.x", "22.11"),
            ("9.1.0+sha512.0a1b", "9.1.0"),
        ] {
            assert_eq!(tag(asked).as_deref(), Some(want), "{asked}");
        }
    }

    #[test]
    fn ranges_take_the_first_line_that_fits() {
        for (asked, want) in [
            (">=18", "26"),
            (">= 18.0.0", "26"),
            ("^22.3.0", "22"),
            ("^20.19.0 || >=22.12.0", "26"),
            ("^18 || ^20", "20"),
            (">=18 <23", "22"),
            (">=18.0.0 <=20", "20"),
            (">16 <20", "18"),
            ("18 - 22", "22"),
            ("*", "26"),
            ("latest", "26"),
            ("~22.3.1", "22.3"),
            ("~22", "22"),
            (">=20.0.0-0", "26"),
            ("22-slim", "22"),
        ] {
            assert_eq!(tag(asked).as_deref(), Some(want), "{asked}");
        }
    }

    #[test]
    fn lines_with_two_numbers() {
        let lines = [13, 14, 12, 11].map(|minor| Version::pair(3, minor));
        for (asked, want) in [
            (">=3.10", Some("3.13")),
            (">=3.10,<3.13", Some("3.12")),
            (">= 3.14", Some("3.14")),
            ("^3.11", Some("3.13")),
            ("~3.11", Some("3.11")),
            ("~=3.11", Some("3.13")),
            ("~=3.11.4", Some("3.11")),
            ("==3.12.*", Some("3.12")),
            (">=3.10,!=3.13.*", Some("3.14")),
            ("3.12.4", Some("3.12.4")),
            (">=3.10,<4.0", Some("3.13")),
            ("<3.0", None),
        ] {
            let got = choose(asked, lines).map(|v| v.to_string());
            assert_eq!(got.as_deref(), want, "{asked}");
        }
    }

    #[test]
    fn nothing_but_numbers_comes_out() {
        for bad in [
            "",
            "22\nRUN id",
            "$VERSION",
            "../x",
            "22.1.1.1",
            "123456",
            ">",
            "|| ||",
            "^x",
            "<4",
            "22.0.0-rc.1",
            "-1",
        ] {
            assert_eq!(tag(bad), None, "{bad:?}");
        }
    }
}
