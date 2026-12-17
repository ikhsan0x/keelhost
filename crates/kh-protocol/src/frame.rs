use serde::Serialize;

use crate::ProtocolError;

/// Size of the big-endian `u32` length prefix.
pub const FRAME_HEADER_LEN: usize = 4;

/// Largest accepted frame body. Helper messages are small; anything bigger
/// is a bug or an attack.
pub const MAX_FRAME_LEN: usize = 64 * 1024;

/// Serializes `msg` as JSON and prepends the length prefix.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, ProtocolError> {
    let body = serde_json::to_vec(msg)?;
    if body.len() > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(body.len()));
    }
    let len = u32::try_from(body.len()).map_err(|_| ProtocolError::FrameTooLarge(body.len()))?;
    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + body.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Validates a length prefix before the caller allocates or reads the body.
pub fn decode_len(header: [u8; FRAME_HEADER_LEN]) -> Result<usize, ProtocolError> {
    let len = usize::try_from(u32::from_be_bytes(header))
        .map_err(|_| ProtocolError::FrameTooLarge(usize::MAX))?;
    if len == 0 {
        return Err(ProtocolError::EmptyFrame);
    }
    if len > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_oversized_and_empty_lengths() {
        assert!(matches!(
            decode_len([0, 0, 0, 0]),
            Err(ProtocolError::EmptyFrame)
        ));
        let too_big = u32::try_from(MAX_FRAME_LEN + 1).unwrap().to_be_bytes();
        assert!(matches!(
            decode_len(too_big),
            Err(ProtocolError::FrameTooLarge(_))
        ));
        assert_eq!(decode_len([0, 0, 0, 7]).unwrap(), 7);
    }

    #[test]
    fn encode_prefixes_length() {
        let f = encode_frame(&"hi").unwrap();
        assert_eq!(&f[..4], &[0, 0, 0, 4]);
        assert_eq!(&f[4..], b"\"hi\"");
    }
}
