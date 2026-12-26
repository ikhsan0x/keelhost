//! Whole volumes on the helper socket (ADR-0020). A volume does not fit a
//! frame, so `volume.export` and `volume.import` carry raw data between
//! two ordinary answers:
//!
//! 1. The helper answers [`OkDetail::StreamReady`](crate::OkDetail) or an
//!    error. After an error nothing else follows.
//! 2. The data, from the helper (export) or from the panel (import), in
//!    chunks: a big-endian `u32` length, then that many bytes. A length of
//!    zero says that the data is complete, or that the helper gave up.
//! 3. The helper answers again and says which.
//!
//! A connection that ends anywhere else means the data is not complete.
//! The helper closes the connection after step 3.

use serde::{Deserialize, Serialize};

use crate::{AppName, FRAME_HEADER_LEN, ProtocolError};

/// Most bytes in one chunk.
pub const MAX_CHUNK_LEN: usize = 64 * 1024;

/// Ends the data.
pub const END_OF_DATA: [u8; FRAME_HEADER_LEN] = [0; FRAME_HEADER_LEN];

/// The length prefix of a chunk, which is never empty.
pub fn chunk_header(len: usize) -> Result<[u8; FRAME_HEADER_LEN], ProtocolError> {
    if len == 0 {
        return Err(ProtocolError::EmptyFrame);
    }
    match u32::try_from(len) {
        Ok(n) if len <= MAX_CHUNK_LEN => Ok(n.to_be_bytes()),
        _ => Err(ProtocolError::FrameTooLarge(len)),
    }
}

/// Validates a chunk's length before the caller allocates or reads it.
/// `None` is the end of the data.
pub fn decode_chunk_len(header: [u8; FRAME_HEADER_LEN]) -> Result<Option<usize>, ProtocolError> {
    if header == END_OF_DATA {
        return Ok(None);
    }
    match usize::try_from(u32::from_be_bytes(header)) {
        Ok(len) if len <= MAX_CHUNK_LEN => Ok(Some(len)),
        Ok(len) => Err(ProtocolError::FrameTooLarge(len)),
        Err(_) => Err(ProtocolError::FrameTooLarge(usize::MAX)),
    }
}

/// Replaces what is in the app's volume with the archive that follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportVolume {
    pub app: AppName,
    /// Delete the current files before the archive is read, for a volume
    /// that has no room for both. Otherwise they stay until the archive
    /// turned out to be complete.
    pub delete_first: bool,
}

/// What `volume.export` could not put into the archive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeftOut {
    pub count: u64,
    /// The first ones, with the reason. Shown to the owner.
    pub first: Vec<String>,
}

impl LeftOut {
    pub const MAX_SHOWN: usize = 5;
    /// Characters kept per line.
    pub const MAX_LINE: usize = 300;

    /// Adds one. `name` is an app's file name, so it may hold anything.
    pub fn add(&mut self, name: &[u8], why: &str) {
        self.count = self.count.saturating_add(1);
        if self.first.len() < Self::MAX_SHOWN {
            let line = format!("{}: {why}", String::from_utf8_lossy(name));
            let clean = line
                .chars()
                .map(|c| if c.is_control() { '?' } else { c })
                .take(Self::MAX_LINE)
                .collect();
            self.first.push(clean);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{OkDetail, Operation, Response, decode_request, encode_frame};

    #[test]
    fn chunk_lengths_are_checked() {
        for len in [1, 7, MAX_CHUNK_LEN] {
            assert_eq!(
                decode_chunk_len(chunk_header(len).unwrap()).unwrap(),
                Some(len)
            );
        }
        assert_eq!(decode_chunk_len(END_OF_DATA).unwrap(), None);
        assert!(chunk_header(0).is_err());
        assert!(chunk_header(MAX_CHUNK_LEN + 1).is_err());
        let too_long = u32::try_from(MAX_CHUNK_LEN + 1).unwrap().to_be_bytes();
        assert!(decode_chunk_len(too_long).is_err());
        assert!(decode_chunk_len([0xff; 4]).is_err());
    }

    #[test]
    fn volumes_are_named_by_app_only() {
        let parse = |op: &str| {
            let version = crate::PROTOCOL_VERSION;
            decode_request(format!(r#"{{"version":{version},"id":1,"op":{op}}}"#).as_bytes())
        };
        let export = parse(r#"{"name":"volume.export","args":{"app":"blog"}}"#).unwrap();
        assert!(matches!(export.op, Operation::VolumeExport(_)));
        let import =
            parse(r#"{"name":"volume.import","args":{"app":"blog","delete_first":false}}"#);
        assert!(matches!(import.unwrap().op, Operation::VolumeImport(_)));
        for bad in [
            r#"{"name":"volume.export","args":{"app":"../blog"}}"#,
            r#"{"name":"volume.export","args":{"app":"blog","kind":"database"}}"#,
            r#"{"name":"volume.export","args":{"app":"blog","path":"/etc"}}"#,
            r#"{"name":"volume.import","args":{"app":"blog"}}"#,
            r#"{"name":"volume.import","args":{"app":"blog","delete_first":false,"to":"/etc"}}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn left_out_is_short_and_clean() {
        let mut left = LeftOut::default();
        for _ in 0..50 {
            left.add(b"a\n\x1b[31m\xff/x", &"y".repeat(1000));
        }
        assert_eq!(left.count, 50);
        assert_eq!(left.first.len(), LeftOut::MAX_SHOWN);
        assert!(left.first[0].starts_with("a??[31m"));
        assert!(!left.first[0].contains(char::is_control));
        let answer = Response::ok(
            u64::MAX,
            OkDetail::VolumeExported {
                files: u64::MAX,
                bytes: u64::MAX,
                consistent: false,
                left_out: LeftOut {
                    count: u64::MAX,
                    first: vec!["\u{10ffff}".repeat(LeftOut::MAX_LINE); LeftOut::MAX_SHOWN],
                },
            },
        );
        assert!(encode_frame(&answer).is_ok());
    }
}
