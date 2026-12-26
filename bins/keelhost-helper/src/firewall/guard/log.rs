//! Reads what sshd writes about logins (ADR-0028).
//!
//! Whoever connects chooses the user name, and sshd repeats it in its
//! messages: `Invalid user x from 192.0.2.1 port 22 from 203.0.113.9 port
//! 4711` is one attempt by 203.0.113.9 with a strange name. So the address
//! is always read from the end of the line, where sshd itself puts it.

use std::net::IpAddr;

/// What one message says about one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Login {
    pub(super) from: IpAddr,
    pub(super) port: u16,
    pub(super) outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Accepted,
    /// A wrong password or code.
    Refused,
    /// The connection ended before anyone was logged in, or asked for a
    /// user that does not exist. sshd does not name refused keys by default,
    /// so this is all there is about them.
    GaveUp,
}

pub(super) fn parse(message: &str) -> Option<Login> {
    if let Some(rest) = message.strip_prefix("Accepted ") {
        // "publickey for USER from ADDRESS port N ssh2: KEY". This user
        // logged in, so the name is one of the server's own accounts.
        let mut words = rest.split(' ').skip(3);
        let (Some("from"), from) = (words.next(), words.next()?) else {
            return None;
        };
        let port = match words.next() {
            Some("port") => words.next()?,
            _ => return None,
        };
        return login(from, port, Outcome::Accepted);
    }
    let text = message.strip_prefix("error: ").unwrap_or(message);
    let text = text.strip_suffix(" [preauth]").unwrap_or(text);
    if text.starts_with("Failed ") {
        let text = text.strip_suffix(" ssh2")?;
        return at_the_end(text, true, Outcome::Refused);
    }
    if text.starts_with("Invalid user ") {
        return at_the_end(text, true, Outcome::GaveUp);
    }
    let ended = [
        "Connection closed by ",
        "Connection reset by ",
        "Disconnected from ",
    ]
    .iter()
    .find_map(|p| text.strip_prefix(p))?;
    let nobody = ["authenticating user ", "invalid user "];
    if nobody.iter().any(|p| ended.starts_with(p)) {
        return at_the_end(text, false, Outcome::GaveUp);
    }
    None
}

/// `... [from ]ADDRESS port N`, read backwards.
fn at_the_end(text: &str, from_word: bool, outcome: Outcome) -> Option<Login> {
    let mut words = text.rsplit(' ');
    let port = words.next()?;
    if words.next()? != "port" {
        return None;
    }
    let from = words.next()?;
    if from_word && words.next()? != "from" {
        return None;
    }
    login(from, port, outcome)
}

fn login(from: &str, port: &str, outcome: Outcome) -> Option<Login> {
    // fe80::1%eth0 is a neighbor on the same cable.
    let from = from.split_once('%').map_or(from, |(address, _)| address);
    Some(Login {
        from: from.parse::<IpAddr>().ok()?.to_canonical(),
        port: port.parse().ok()?,
        outcome,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(message: &str) -> Option<(String, u16, Outcome)> {
        parse(message).map(|l| (l.from.to_string(), l.port, l.outcome))
    }

    fn is(from: &str, port: u16, outcome: Outcome) -> Option<(String, u16, Outcome)> {
        Some((from.to_owned(), port, outcome))
    }

    // Messages as OpenSSH 9.2 and 9.6 write them.
    #[test]
    fn messages_of_sshd() {
        use Outcome::{Accepted, GaveUp, Refused};
        for (message, want) in [
            (
                "Accepted publickey for kevin from 203.0.113.7 port 50112 ssh2: ED25519 SHA256:abc",
                is("203.0.113.7", 50112, Accepted),
            ),
            (
                "Accepted password for root from 2001:db8::7 port 50112 ssh2",
                is("2001:db8::7", 50112, Accepted),
            ),
            (
                "Failed password for root from 203.0.113.9 port 4711 ssh2",
                is("203.0.113.9", 4711, Refused),
            ),
            (
                "Failed password for invalid user admin from ::ffff:203.0.113.9 port 4711 ssh2",
                is("203.0.113.9", 4711, Refused),
            ),
            (
                "Failed keyboard-interactive/pam for root from 203.0.113.9 port 4711 ssh2",
                is("203.0.113.9", 4711, Refused),
            ),
            (
                "Invalid user oracle from 203.0.113.9 port 4711",
                is("203.0.113.9", 4711, GaveUp),
            ),
            (
                "Invalid user  from 203.0.113.9 port 4711",
                is("203.0.113.9", 4711, GaveUp),
            ),
            (
                "Connection closed by authenticating user root 203.0.113.9 port 4711 [preauth]",
                is("203.0.113.9", 4711, GaveUp),
            ),
            (
                "Connection reset by invalid user pi 203.0.113.9 port 4711 [preauth]",
                is("203.0.113.9", 4711, GaveUp),
            ),
            (
                "Disconnected from authenticating user root 203.0.113.9 port 4711 [preauth]",
                is("203.0.113.9", 4711, GaveUp),
            ),
            // The owner logging out, and lines about nobody's login.
            ("Disconnected from user kevin 203.0.113.7 port 50112", None),
            ("Connection closed by 203.0.113.9 port 4711", None),
            (
                "Received disconnect from 203.0.113.9 port 4711:11: Bye",
                None,
            ),
            ("Server listening on 0.0.0.0 port 22.", None),
            (
                "pam_unix(sshd:session): session opened for user kevin",
                None,
            ),
            ("", None),
        ] {
            assert_eq!(seen(message), want, "{message}");
        }
    }

    #[test]
    fn a_user_name_cannot_blame_another_address() {
        let victim = "x from 192.0.2.1 port 22";
        for message in [
            format!("Invalid user {victim} from 203.0.113.9 port 4711"),
            format!("Failed password for invalid user {victim} ssh2 from 203.0.113.9 port 4711 ssh2"),
            format!("Connection closed by invalid user {victim} 203.0.113.9 port 4711 [preauth]"),
            "Connection closed by invalid user x 192.0.2.1 port 22 [preauth] 203.0.113.9 port 4711 [preauth]"
                .to_owned(),
        ] {
            let (from, ..) = seen(&message).unwrap();
            assert_eq!(from, "203.0.113.9", "{message}");
        }
        // Nor can it pass for a login that worked.
        assert_eq!(
            seen(
                "Invalid user Accepted publickey for a from 192.0.2.1 port 1 ssh2: from 203.0.113.9 port 4711"
            ),
            is("203.0.113.9", 4711, Outcome::GaveUp)
        );
        // Cut off before the address: nothing to go by.
        assert_eq!(
            seen("Invalid user x from 192.0.2.1 port 22 from 203.0"),
            None
        );
    }
}
