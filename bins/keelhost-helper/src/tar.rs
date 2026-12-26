//! The archive format of a volume backup: GNU tar, written and read here
//! so that the root helper needs no library for it. Any `tar` can list and
//! unpack what [`Builder`] writes. [`Entries`] is stricter than that: it
//! reads what [`Builder`] writes and refuses the rest.
//!
//! This module only turns headers into bytes and back. What an entry may
//! do to a volume is up to `archive`.

use std::io::{ErrorKind, Read, Write};

pub const BLOCK: usize = 512;

/// Longest name or link target in an archive. Linux paths end at 4096, but
/// the walk is relative to open directories and can go deeper.
pub const MAX_NAME: usize = 64 * 1024;

/// Pieces of data in one sparse file. One with more is not worth it.
pub const MAX_EXTENTS: usize = 64 * 1024;

const LONG_NAME: &[u8] = b"././@LongLink";
const MAGIC: &[u8] = b"ustar  \0";

/// Where a sparse file has data: (offset, length), in order.
pub type Extents = Vec<(u64, u64)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// `extents` is `None` for a file without holes.
    File {
        size: u64,
        extents: Option<Extents>,
    },
    Dir,
    Symlink {
        target: Vec<u8>,
    },
    /// Another name of a file earlier in the archive.
    HardLink {
        first: Vec<u8>,
    },
}

/// One entry, without the data of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Relative, components separated by `/`, not checked here.
    pub name: Vec<u8>,
    pub kind: Kind,
    /// Permission bits only.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Seconds since the Unix epoch.
    pub modified: i64,
}

impl Entry {
    /// Bytes of data that follow the header.
    pub fn stored(&self) -> u64 {
        match &self.kind {
            Kind::File {
                extents: Some(e), ..
            } => e.iter().map(|(_, len)| len).sum(),
            Kind::File { size, .. } => *size,
            _ => 0,
        }
    }
}

/// Bytes that fill the last block of `len` bytes of data.
pub fn padding(len: u64) -> usize {
    let rest = usize::try_from(len % BLOCK as u64).unwrap_or(0);
    (BLOCK - rest) % BLOCK
}

/// Writes a number as octal text, or in GNU's binary form if it is
/// negative or does not fit.
fn put_number(field: &mut [u8], value: i64) {
    let digits = field.len() - 1;
    let text = format!("{value:0digits$o}");
    if value >= 0 && text.len() == digits {
        field[..digits].copy_from_slice(text.as_bytes());
        field[digits] = 0;
        return;
    }
    let fill = if value < 0 { 0xff } else { 0 };
    field.fill(fill);
    let start = field.len().saturating_sub(8);
    let bytes = value.to_be_bytes();
    let skip = bytes.len() - (field.len() - start);
    field[start..].copy_from_slice(&bytes[skip..]);
    field[0] = if value < 0 { 0xff } else { 0x80 };
}

fn get_number(field: &[u8]) -> Option<i64> {
    let first = *field.first()?;
    if first & 0x80 != 0 {
        // Two's complement, with the sign in the bit below the marker.
        let mut value: i128 = if first & 0x40 != 0 { -1 } else { 0 };
        value = (value << 6) | i128::from(first & 0x3f);
        for b in &field[1..] {
            // At most 11 more bytes: 94 bits in all.
            value = (value << 8) | i128::from(*b);
        }
        return i64::try_from(value).ok();
    }
    let end = field
        .iter()
        .position(|b| matches!(b, 0 | b' '))
        .unwrap_or(field.len());
    let (digits, rest) = field.split_at(end);
    if digits.is_empty() || !rest.iter().all(|b| matches!(b, 0 | b' ')) {
        return None;
    }
    digits.iter().try_fold(0i64, |n, d| match d {
        b'0'..=b'7' => n.checked_mul(8)?.checked_add(i64::from(d - b'0')),
        _ => None,
    })
}

fn get_size(field: &[u8]) -> Option<u64> {
    get_number(field).and_then(|n| u64::try_from(n).ok())
}

fn checksum(h: &[u8; BLOCK]) -> i64 {
    h.iter()
        .enumerate()
        .map(|(i, b)| i64::from(if (148..156).contains(&i) { b' ' } else { *b }))
        .sum()
}

fn seal(h: &mut [u8; BLOCK]) {
    let sum = checksum(h);
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

fn number(value: u64) -> std::io::Result<i64> {
    i64::try_from(value).map_err(|_| std::io::Error::other("a size does not fit the archive"))
}

/// Writes entries. The caller writes the data of a file itself, exactly
/// [`Entry::stored`] bytes, and then calls [`Builder::pad`].
#[derive(Debug)]
pub struct Builder<W> {
    out: W,
}

impl<W: Write> Builder<W> {
    pub fn new(out: W) -> Self {
        Self { out }
    }

    pub fn out(&mut self) -> &mut W {
        &mut self.out
    }

    /// A name or link target that does not fit its header field.
    fn long(&mut self, flag: u8, value: &[u8]) -> std::io::Result<()> {
        let len = value.len() + 1;
        let mut h = [0u8; BLOCK];
        h[..LONG_NAME.len()].copy_from_slice(LONG_NAME);
        for (range, n) in [(100..108, 0), (108..116, 0), (116..124, 0), (136..148, 0)] {
            put_number(&mut h[range], n);
        }
        put_number(&mut h[124..136], number(len as u64)?);
        h[156] = flag;
        h[257..265].copy_from_slice(MAGIC);
        seal(&mut h);
        self.out.write_all(&h)?;
        self.out.write_all(value)?;
        self.out.write_all(&[0])?;
        self.pad(len as u64)
    }

    pub fn entry(&mut self, e: &Entry) -> std::io::Result<()> {
        let mut name = e.name.clone();
        let (flag, link): (u8, &[u8]) = match &e.kind {
            Kind::File { extents: None, .. } => (b'0', &[]),
            Kind::File { .. } => (b'S', &[]),
            Kind::Dir => {
                name.push(b'/');
                (b'5', &[])
            }
            Kind::Symlink { target } => (b'2', target),
            Kind::HardLink { first } => (b'1', first),
        };
        if link.len() > 100 {
            self.long(b'K', link)?;
        }
        if name.len() > 100 {
            self.long(b'L', &name)?;
        }
        let mut h = [0u8; BLOCK];
        let short = &name[..name.len().min(100)];
        h[..short.len()].copy_from_slice(short);
        put_number(&mut h[100..108], i64::from(e.mode));
        put_number(&mut h[108..116], i64::from(e.uid));
        put_number(&mut h[116..124], i64::from(e.gid));
        put_number(&mut h[124..136], number(e.stored())?);
        put_number(&mut h[136..148], e.modified);
        h[156] = flag;
        let short = &link[..link.len().min(100)];
        h[157..157 + short.len()].copy_from_slice(short);
        h[257..265].copy_from_slice(MAGIC);
        let Kind::File {
            size,
            extents: Some(extents),
        } = &e.kind
        else {
            seal(&mut h);
            return self.out.write_all(&h);
        };
        // GNU tar ends the list with an empty piece if the file ends with
        // a hole, and so finds where to cut it off.
        let mut all = extents.clone();
        if all.last().is_none_or(|(at, len)| at + len != *size) {
            all.push((*size, 0));
        }
        let (first, rest) = all.split_at(all.len().min(4));
        put_extents(&mut h[386..482], first)?;
        h[482] = u8::from(!rest.is_empty());
        put_number(&mut h[483..495], number(*size)?);
        seal(&mut h);
        self.out.write_all(&h)?;
        let mut pieces = rest.chunks(21).peekable();
        while let Some(piece) = pieces.next() {
            let mut block = [0u8; BLOCK];
            put_extents(&mut block[..504], piece)?;
            block[504] = u8::from(pieces.peek().is_some());
            self.out.write_all(&block)?;
        }
        Ok(())
    }

    /// Fills the last block after `len` bytes of data.
    pub fn pad(&mut self, len: u64) -> std::io::Result<()> {
        self.out.write_all(&[0u8; BLOCK][..padding(len)])
    }

    /// Marks the end of the archive.
    pub fn finish(mut self) -> std::io::Result<W> {
        self.out.write_all(&[0u8; BLOCK * 2])?;
        self.out.flush()?;
        Ok(self.out)
    }
}

fn put_extents(field: &mut [u8], extents: &[(u64, u64)]) -> std::io::Result<()> {
    for (slot, (at, len)) in field.chunks_exact_mut(24).zip(extents) {
        put_number(&mut slot[..12], number(*at)?);
        put_number(&mut slot[12..], number(*len)?);
    }
    Ok(())
}

/// Adds the pieces in `field`; an unused slot is all zeros.
fn get_extents(field: &[u8], out: &mut Extents) -> Option<()> {
    for slot in field.chunks_exact(24) {
        if slot.iter().all(|b| *b == 0) {
            continue;
        }
        out.push((get_size(&slot[..12])?, get_size(&slot[12..])?));
    }
    Some(())
}

#[derive(Debug)]
pub enum TarError {
    /// Reading the archive failed, or it broke off.
    Read(std::io::Error),
    /// It is no archive that [`Builder`] wrote.
    Invalid(&'static str),
}

impl std::fmt::Display for TarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TarError::Read(e) if e.kind() == ErrorKind::UnexpectedEof => {
                f.write_str("the archive is incomplete")
            }
            TarError::Read(e) => write!(f, "reading the archive: {e}"),
            TarError::Invalid(m) => write!(f, "the archive is damaged: {m}"),
        }
    }
}

impl std::error::Error for TarError {}

impl From<std::io::Error> for TarError {
    fn from(e: std::io::Error) -> Self {
        TarError::Read(e)
    }
}

/// Reads entries. The caller reads the data of a file itself, exactly
/// [`Entry::stored`] bytes and [`padding`], before it asks for the next.
#[derive(Debug)]
pub struct Entries<R> {
    input: R,
}

impl<R: Read> Entries<R> {
    pub fn new(input: R) -> Self {
        Self { input }
    }

    pub fn input(&mut self) -> &mut R {
        &mut self.input
    }

    fn block(&mut self) -> Result<[u8; BLOCK], TarError> {
        let mut b = [0u8; BLOCK];
        self.input.read_exact(&mut b)?;
        Ok(b)
    }

    /// Skips what fills the last block of `len` bytes.
    pub fn skip_padding(&mut self, len: u64) -> Result<(), TarError> {
        let mut rest = [0u8; BLOCK];
        Ok(self.input.read_exact(&mut rest[..padding(len)])?)
    }

    /// `None` at the end, once the input has ended there too.
    pub fn next_entry(&mut self) -> Result<Option<Entry>, TarError> {
        let (mut name, mut link) = (None, None);
        loop {
            let h = self.block()?;
            if h.iter().all(|b| *b == 0) {
                if name.is_some() || link.is_some() {
                    return Err(TarError::Invalid("a long name without an entry"));
                }
                self.end()?;
                return Ok(None);
            }
            if get_number(&h[148..156]) != Some(checksum(&h)) {
                return Err(TarError::Invalid("wrong checksum"));
            }
            if &h[257..265] != MAGIC {
                return Err(TarError::Invalid("unknown format"));
            }
            match h[156] {
                b'L' if name.is_none() => name = Some(self.long(&h)?),
                b'K' if link.is_none() => link = Some(self.long(&h)?),
                _ => return self.entry(&h, name, link).map(Some),
            }
        }
    }

    fn end(&mut self) -> Result<(), TarError> {
        if self.block()?.iter().any(|b| *b != 0) {
            return Err(TarError::Invalid("data after the end"));
        }
        let mut more = [0u8; 1];
        loop {
            match self.input.read(&mut more) {
                Ok(0) => return Ok(()),
                Ok(_) => return Err(TarError::Invalid("data after the end")),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn long(&mut self, h: &[u8; BLOCK]) -> Result<Vec<u8>, TarError> {
        let len = get_size(&h[124..136])
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (2..=MAX_NAME).contains(n))
            .ok_or(TarError::Invalid("a name of an impossible length"))?;
        let mut value = vec![0u8; len];
        self.input.read_exact(&mut value)?;
        self.skip_padding(len as u64)?;
        if value.pop() != Some(0) {
            return Err(TarError::Invalid("a long name that does not end"));
        }
        Ok(value)
    }

    fn entry(
        &mut self,
        h: &[u8; BLOCK],
        name: Option<Vec<u8>>,
        link: Option<Vec<u8>>,
    ) -> Result<Entry, TarError> {
        const NUMBER: TarError = TarError::Invalid("a number that makes no sense");
        let text =
            |field: &[u8]| -> Vec<u8> { field.iter().copied().take_while(|b| *b != 0).collect() };
        let small = |field: &[u8]| {
            get_size(field)
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(NUMBER)
        };
        let size = get_size(&h[124..136]).ok_or(NUMBER)?;
        let mut name = name.unwrap_or_else(|| text(&h[..100]));
        let link = link.unwrap_or_else(|| text(&h[157..257]));
        let kind = match h[156] {
            b'0' => Kind::File {
                size,
                extents: None,
            },
            b'S' => self.sparse(h, size)?,
            b'5' => {
                if name.pop() != Some(b'/') {
                    return Err(TarError::Invalid("a directory without a slash"));
                }
                Kind::Dir
            }
            b'2' => Kind::Symlink { target: link },
            b'1' => Kind::HardLink { first: link },
            _ => return Err(TarError::Invalid("an entry of an unknown kind")),
        };
        if size != 0 && !matches!(kind, Kind::File { .. }) {
            return Err(TarError::Invalid("data where there can be none"));
        }
        Ok(Entry {
            name,
            kind,
            mode: small(&h[100..108])?,
            uid: small(&h[108..116])?,
            gid: small(&h[116..124])?,
            modified: get_number(&h[136..148]).ok_or(NUMBER)?,
        })
    }

    /// Reads the rest of a sparse file's header. The pieces must be in
    /// order, inside the file, and add up to the data that follows.
    fn sparse(&mut self, h: &[u8; BLOCK], stored: u64) -> Result<Kind, TarError> {
        const BAD: TarError = TarError::Invalid("a sparse file that makes no sense");
        let size = get_size(&h[483..495]).ok_or(BAD)?;
        let mut extents = Extents::new();
        get_extents(&h[386..482], &mut extents).ok_or(BAD)?;
        let mut more = h[482] != 0;
        while more {
            let block = self.block()?;
            get_extents(&block[..504], &mut extents).ok_or(BAD)?;
            more = block[504] != 0;
            if extents.len() > MAX_EXTENTS + 1 {
                return Err(BAD);
            }
        }
        let (mut end, mut sum) = (0u64, 0u64);
        for (at, len) in &extents {
            if *at < end {
                return Err(BAD);
            }
            end = at.checked_add(*len).filter(|e| *e <= size).ok_or(BAD)?;
            // No overflow: the pieces do not overlap.
            sum += len;
        }
        extents.retain(|(_, len)| *len > 0);
        if sum != stored {
            return Err(BAD);
        }
        Ok(Kind::File {
            size,
            extents: Some(extents),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &[u8], kind: Kind) -> Entry {
        Entry {
            name: name.to_vec(),
            kind,
            mode: 0o644,
            uid: 33,
            gid: 65_535,
            modified: 1_800_000_000,
        }
    }

    fn file(size: u64) -> Kind {
        Kind::File {
            size,
            extents: None,
        }
    }

    /// An archive of entries whose data is all `x`.
    fn build(entries: &[Entry]) -> Vec<u8> {
        let mut b = Builder::new(Vec::new());
        for e in entries {
            b.entry(e).unwrap();
            let stored = e.stored();
            let data = vec![b'x'; usize::try_from(stored).unwrap()];
            b.out().write_all(&data).unwrap();
            b.pad(stored).unwrap();
        }
        b.finish().unwrap()
    }

    fn read(tar: &[u8]) -> Result<Vec<Entry>, TarError> {
        let mut entries = Entries::new(tar);
        let mut out = Vec::new();
        while let Some(e) = entries.next_entry()? {
            let stored = e.stored();
            let copied =
                std::io::copy(&mut entries.input().take(stored), &mut std::io::sink()).unwrap();
            if copied != stored {
                return Err(TarError::Read(ErrorKind::UnexpectedEof.into()));
            }
            entries.skip_padding(stored)?;
            out.push(e);
        }
        Ok(out)
    }

    fn samples() -> Vec<Entry> {
        let long = vec![vec![b'd'; 60]; 5].join(&b'/');
        let many: Extents = (0..60).map(|i| (i * 8192, 4096)).collect();
        vec![
            entry(b"a.txt", file(5)),
            entry(b"empty", file(0)),
            entry(&[b'n'; 100], file(512)),
            entry(&[b'n'; 101], file(513)),
            entry(b"\xff\n", file(1)),
            entry(&long, Kind::Dir),
            entry(&[b'd'; 100], Kind::Dir),
            entry(
                b"link",
                Kind::Symlink {
                    target: [b't'; 300].to_vec(),
                },
            ),
            entry(
                b"again",
                Kind::HardLink {
                    first: b"a.txt".to_vec(),
                },
            ),
            entry(
                b"hole",
                Kind::File {
                    size: 1 << 40,
                    extents: Some(vec![]),
                },
            ),
            entry(
                b"sparse",
                Kind::File {
                    size: 1 << 40,
                    extents: Some(many),
                },
            ),
            entry(
                b"to the end",
                Kind::File {
                    size: 1000,
                    extents: Some(vec![(900, 100)]),
                },
            ),
            Entry {
                modified: -1,
                mode: 0o1777,
                ..entry(b"old", file(1))
            },
            Entry {
                modified: 1 << 40,
                ..entry(b"far", file(1))
            },
        ]
    }

    #[test]
    fn what_is_written_is_read_back() {
        assert_eq!(read(&build(&samples())).unwrap(), samples());
        assert_eq!(read(&build(&[])).unwrap(), []);
    }

    #[test]
    fn numbers_of_any_size() {
        for len in [8, 12] {
            for n in [0, 1, 0o777_7777, 0o1000_0000, -1, -12345] {
                let mut field = vec![0u8; len];
                put_number(&mut field, n);
                assert_eq!(get_number(&field), Some(n), "{n} in {len}");
            }
        }
        for n in [i64::MAX, i64::MIN, 1 << 33] {
            let mut field = [0u8; 12];
            put_number(&mut field, n);
            assert_eq!(get_number(&field), Some(n));
        }
        for bad in [&b""[..], b"\0\0", b"8\0", b"1 2\0", b"-1\0"] {
            assert_eq!(get_number(bad), None, "{bad:?}");
        }
        assert_eq!(get_number(&[0xbf; 12]), None);
    }

    #[test]
    fn an_archive_that_breaks_off_is_refused_wherever_it_ends() {
        let tar = build(&samples());
        for end in (0..tar.len()).step_by(97).chain([tar.len() - 1]) {
            assert!(read(&tar[..end]).is_err(), "cut at {end}");
        }
        // Cut after an entry, where a careless reader sees nothing wrong.
        assert!(read(&tar[..tar.len() - 2 * BLOCK]).is_err());
        assert!(read(&[tar.as_slice(), &[0]].concat()).is_err());
    }

    #[test]
    fn damaged_and_foreign_headers_are_refused() {
        let one = build(&[entry(b"a", file(1))]);
        for at in [0, 105, 130, 156, 258] {
            let mut tar = one.clone();
            tar[at] ^= 1;
            assert!(read(&tar).is_err(), "changed byte {at}");
        }
        let with = |change: &dyn Fn(&mut [u8; BLOCK])| {
            let mut tar = one.clone();
            let mut h = [0u8; BLOCK];
            h.copy_from_slice(&tar[..BLOCK]);
            change(&mut h);
            seal(&mut h);
            tar[..BLOCK].copy_from_slice(&h);
            read(&tar)
        };
        assert!(with(&|_| {}).is_ok());
        // Devices, pipes, PAX headers, links with data.
        for kind in *b"134567xgLKDMNV\0" {
            assert!(with(&|h| h[156] = kind).is_err(), "{}", char::from(kind));
        }
        assert!(with(&|h| put_number(&mut h[108..116], -1)).is_err());
        assert!(with(&|h| put_number(&mut h[124..136], -1)).is_err());
        assert!(with(&|h| put_number(&mut h[124..136], i64::MAX)).is_err());
    }

    #[test]
    fn sparse_maps_must_make_sense() {
        let sparse = |size, extents: Extents| {
            entry(
                b"s",
                Kind::File {
                    size,
                    extents: Some(extents),
                },
            )
        };
        assert!(read(&build(&[sparse(100, vec![(0, 10), (50, 10)])])).is_ok());
        for bad in [
            sparse(100, vec![(50, 10), (0, 10)]),
            sparse(100, vec![(0, 10), (5, 10)]),
            sparse(100, vec![(95, 10)]),
        ] {
            assert!(read(&build(std::slice::from_ref(&bad))).is_err(), "{bad:?}");
        }
    }
}
