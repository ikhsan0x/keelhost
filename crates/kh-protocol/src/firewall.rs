//! Arguments and answers of the `firewall.*` operations (ADR-0022).
//!
//! The owner's rules only say which extra ports are open and which
//! addresses are blocked. There is no field for SSH, for the web ports or
//! for a raw rule: the helper fixes those itself, so the panel can neither
//! close SSH nor write firewall code.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Tcp,
    Udp,
}

impl Transport {
    pub fn as_str(self) -> &'static str {
        match self {
            Transport::Tcp => "tcp",
            Transport::Udp => "udp",
        }
    }
}

/// One address or a network such as `203.0.113.0/24` or `2001:db8::/32`.
/// Host bits are cleared, so two spellings of one network are equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

impl IpNet {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let err = || format!("{raw:?} is not an IP address or network");
        let (addr, prefix) = match raw.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (raw, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| err())?;
        // `::ffff:203.0.113.7` would look like IPv6 and never match.
        if matches!(addr, IpAddr::V6(a) if a.to_ipv4_mapped().is_some()) {
            return Err(err());
        }
        let max = max_prefix(&addr);
        let prefix = match prefix {
            None => max,
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse().ok().filter(|p| *p <= max).ok_or_else(err)?
            }
            Some(_) => return Err(err()),
        };
        Ok(Self {
            addr: masked(addr, prefix),
            prefix,
        })
    }

    /// The network's first address.
    pub fn addr(&self) -> IpAddr {
        self.addr
    }

    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    pub fn is_ipv4(&self) -> bool {
        self.addr.is_ipv4()
    }

    /// True when every address of `other` is in this network.
    pub fn contains(&self, other: &IpNet) -> bool {
        self.is_ipv4() == other.is_ipv4()
            && self.prefix <= other.prefix
            && masked(other.addr, self.prefix) == self.addr
    }

    /// True when the two networks share at least one address.
    pub fn overlaps(&self, other: &IpNet) -> bool {
        self.contains(other) || other.contains(self)
    }
}

fn max_prefix(addr: &IpAddr) -> u8 {
    if addr.is_ipv4() { 32 } else { 128 }
}

fn masked(addr: IpAddr, prefix: u8) -> IpAddr {
    match addr {
        IpAddr::V4(a) => {
            let mask = u32::MAX
                .checked_shl(32 - u32::from(prefix.min(32)))
                .unwrap_or(0);
            IpAddr::V4(Ipv4Addr::from_bits(a.to_bits() & mask))
        }
        IpAddr::V6(a) => {
            let mask = u128::MAX
                .checked_shl(128 - u32::from(prefix.min(128)))
                .unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from_bits(a.to_bits() & mask))
        }
    }
}

impl std::fmt::Display for IpNet {
    /// A single address is written without its prefix length.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.prefix == max_prefix(&self.addr) {
            write!(f, "{}", self.addr)
        } else {
            write!(f, "{}/{}", self.addr, self.prefix)
        }
    }
}

impl TryFrom<String> for IpNet {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<IpNet> for String {
    fn from(value: IpNet) -> Self {
        value.to_string()
    }
}

/// The owner's reminder of what a rule is for. It is stored with the rule
/// and shown in the panel; it never becomes part of the firewall's code.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RuleNote(String);

impl RuleNote {
    /// Most bytes in a note.
    pub const MAX_LEN: usize = 64;

    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.len() > Self::MAX_LEN || raw.chars().any(char::is_control) {
            return Err(format!(
                "a note is one line of at most {} characters",
                Self::MAX_LEN
            ));
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RuleNote {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<RuleNote> for String {
    fn from(value: RuleNote) -> Self {
        value.0
    }
}

/// Ports `first` to `last`, both included. One port has the same twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortRange {
    pub first: u16,
    pub last: u16,
}

impl PortRange {
    pub fn single(port: u16) -> Self {
        Self {
            first: port,
            last: port,
        }
    }

    pub fn contains(&self, port: u16) -> bool {
        (self.first..=self.last).contains(&port)
    }
}

impl std::fmt::Display for PortRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.first == self.last {
            write!(f, "{}", self.first)
        } else {
            write!(f, "{}-{}", self.first, self.last)
        }
    }
}

/// Opens ports on the server itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowRule {
    pub transport: Transport,
    pub ports: PortRange,
    /// Who may connect; empty means everyone.
    pub from: Vec<IpNet>,
    pub note: RuleNote,
}

impl AllowRule {
    pub const MAX_FROM: usize = 8;
}

/// Keeps an address away from the web ports and every opened port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockRule {
    pub net: IpNet,
    pub note: RuleNote,
}

/// Everything the owner decides about the host firewall.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirewallRules {
    /// Off means Keelhost filters nothing on the server's own ports.
    pub enabled: bool,
    pub allow: Vec<AllowRule>,
    pub block: Vec<BlockRule>,
}

impl FirewallRules {
    pub const MAX_ALLOW: usize = 32;
    pub const MAX_BLOCK: usize = 200;
    /// Always open while the firewall is on, for Caddy: 80 and 443 over
    /// TCP, and 443 over UDP (HTTP/3). SSH stays open as well.
    pub const WEB_PORTS: [u16; 2] = [80, 443];
}

/// Puts new rules to work on trial: unless `firewall.confirm` follows in
/// time, the helper goes back to the saved ones by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyFirewall {
    /// The revision these rules were edited from.
    pub base: u64,
    pub rules: FirewallRules,
}

/// Names the trial to keep or to undo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialRef {
    pub trial: u64,
}

/// A change that waits for `firewall.confirm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trial {
    pub trial: u64,
    pub seconds_left: u32,
}

/// A port some program on the server listens on beyond loopback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listening {
    pub transport: Transport,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirewallState {
    /// Counts saved changes; `firewall.apply` must name it.
    pub revision: u64,
    /// The rules in use, on trial or not.
    pub rules: FirewallRules,
    pub trial: Option<Trial>,
    /// The kernel has exactly these rules right now.
    pub loaded: bool,
    /// Always open while the firewall is on.
    pub ssh_ports: Vec<u16>,
    /// At most [`FirewallState::MAX_LISTENING`], lowest ports first.
    pub listening: Vec<Listening>,
    /// ufw is on as well, so an opened port also needs a ufw rule.
    pub ufw: bool,
}

impl FirewallState {
    pub const MAX_SSH_PORTS: usize = 8;
    pub const MAX_LISTENING: usize = 64;
}

/// Turns the guard against guessed SSH passwords on or off. No operation
/// can block an address: only failed logins do that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSshGuard {
    pub enabled: bool,
}

/// Lets a blocked address try again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSsh {
    /// As [`SshBlock::net`] names it, or any address in it.
    pub net: IpNet,
}

/// An address that failed to log in over SSH too often.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshBlock {
    /// One IPv4 address, or an IPv6 /64.
    pub net: IpNet,
    pub seconds_left: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshGuardState {
    pub enabled: bool,
    /// False when it is on but sshd's messages cannot be read.
    pub watching: bool,
    /// At most [`SshGuardState::MAX_LISTED`], the longest blocks first.
    pub blocked: Vec<SshBlock>,
    /// All blocked addresses, listed or not.
    pub total: u32,
}

impl SshGuardState {
    pub const MAX_LISTED: usize = 200;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(raw: &str) -> IpNet {
        IpNet::parse(raw).unwrap()
    }

    #[test]
    fn networks_are_normalized() {
        for (raw, shown) in [
            ("203.0.113.7", "203.0.113.7"),
            ("203.0.113.7/32", "203.0.113.7"),
            ("203.0.113.7/24", "203.0.113.0/24"),
            ("0.0.0.0/0", "0.0.0.0/0"),
            ("2001:DB8::1/32", "2001:db8::/32"),
            ("2001:db8::1", "2001:db8::1"),
            ("::/0", "::/0"),
        ] {
            assert_eq!(net(raw).to_string(), shown, "{raw}");
            assert_eq!(net(shown), net(raw), "{raw}");
        }
    }

    #[test]
    fn rejects_what_is_not_a_network() {
        for bad in [
            "",
            "example.com",
            "203.0.113",
            "203.0.113.7/33",
            "203.0.113.7/",
            "203.0.113.7/+8",
            "203.0.113.7/ 8",
            " 203.0.113.7",
            "203.0.113.7/255.255.255.0",
            "203.0.113.1-203.0.113.9",
            "2001:db8::/129",
            "fe80::1%eth0",
            "::ffff:203.0.113.7",
            "1.2.3.4; drop",
            "{ 1.2.3.4 }",
        ] {
            assert!(IpNet::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn containment() {
        assert!(net("10.0.0.0/8").contains(&net("10.1.2.3")));
        assert!(net("10.0.0.0/8").contains(&net("10.0.0.0/8")));
        assert!(!net("10.1.2.3").contains(&net("10.0.0.0/8")));
        assert!(net("10.1.2.3").overlaps(&net("10.0.0.0/8")));
        assert!(!net("10.0.0.0/8").overlaps(&net("11.0.0.0/8")));
        assert!(!net("0.0.0.0/0").contains(&net("::1")));
        assert!(net("::/0").contains(&net("2001:db8::1")));
    }

    #[test]
    fn notes_are_one_short_line() {
        assert!(RuleNote::parse("").is_ok());
        assert!(RuleNote::parse("WireGuard untuk kantor \"utama\"").is_ok());
        assert!(RuleNote::parse(&"x".repeat(RuleNote::MAX_LEN + 1)).is_err());
        assert!(RuleNote::parse("a\nb").is_err());
        assert!(RuleNote::parse("a\u{0}").is_err());
    }
}
