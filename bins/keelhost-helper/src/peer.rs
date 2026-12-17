//! Peer authentication with `SO_PEERCRED`.

use std::os::unix::net::UnixStream;

/// Credentials of the process on the other end of a Unix socket, as
/// reported by the kernel at connect time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerCred {
    pub pid: i32,
    pub uid: u32,
    pub gid: u32,
}

pub fn peer_cred(stream: &UnixStream) -> std::io::Result<PeerCred> {
    let cred = rustix::net::sockopt::socket_peercred(stream)?;
    Ok(PeerCred {
        pid: cred.pid.as_raw_nonzero().get(),
        uid: cred.uid.as_raw(),
        gid: cred.gid.as_raw(),
    })
}

/// Only listed UIDs may talk to the helper. An empty list allows nobody.
pub fn is_allowed(cred: &PeerCred, allowed_uids: &[u32]) -> bool {
    allowed_uids.contains(&cred.uid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_own_credentials_from_a_socket_pair() {
        let (a, _b) = UnixStream::pair().unwrap();
        let cred = peer_cred(&a).unwrap();
        assert_eq!(cred.uid, rustix::process::getuid().as_raw());
        assert!(is_allowed(&cred, &[cred.uid]));
        assert!(!is_allowed(&cred, &[]));
        assert!(!is_allowed(&cred, &[cred.uid.wrapping_add(1)]));
    }
}
