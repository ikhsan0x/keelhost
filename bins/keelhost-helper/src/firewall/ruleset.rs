//! Turns the owner's rules into one nftables script (ADR-0022).
//!
//! Everything here is built from numbers, `IpNet` values and fixed text.
//! Notes and other strings from the request never reach the script.
//!
//! Rules look at packets in the direction client to server even when the
//! connection is already open: only answers to connections the *server*
//! started pass by connection state alone. So a rule set that would keep
//! the owner out also cuts the SSH tunnel their panel runs through, right
//! away. Their confirmation then never arrives and the trial ends by
//! itself. The same goes the other way: a confirmation that does arrive
//! through SSH proves that SSH still works from there.

use std::fmt::Write;

use kh_protocol::{AllowRule, FirewallRules, IpNet, PortRange};

/// Keelhost's own table. Docker, ufw and the container rules in
/// `keelhost-firewall.sh` live in other tables and are never touched.
pub const TABLE: &str = "inet keelhost";

const COMMENT: &str = "keelhost:";

/// An nftables script and the mark by which the helper recognizes it in
/// the kernel later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub text: String,
    pub mark: String,
}

/// Replaces the whole table in one transaction: the kernel takes all of
/// the new rules or keeps all of the old ones.
pub fn build(rules: &FirewallRules, ssh_ports: &[u16]) -> Script {
    let body = body(rules, ssh_ports);
    let mark = format!("{COMMENT}{:016x}", fnv1a(body.as_bytes()));
    let text = format!(
        "add table {TABLE}\ndelete table {TABLE}\ntable {TABLE} {{\n\tcomment \"{mark}\"\n{body}}}\n"
    );
    Script { text, mark }
}

/// Removes the table, and does nothing if there is none.
pub fn remove() -> String {
    format!("add table {TABLE}\ndelete table {TABLE}\n")
}

/// The mark in the output of `nft list table`, if it is one of ours.
pub fn listed_mark(listing: &str) -> Option<&str> {
    listing
        .lines()
        .filter_map(|l| l.trim().strip_prefix("comment \""))
        .filter_map(|l| l.strip_suffix('"'))
        .find(|c| c.starts_with(COMMENT))
}

fn body(rules: &FirewallRules, ssh_ports: &[u16]) -> String {
    let blocked: Vec<IpNet> = rules.block.iter().map(|b| b.net).collect();
    let (blocked4, blocked6) = by_family(&blocked);
    let ssh = join(ssh_ports);
    let web = join(&FirewallRules::WEB_PORTS);
    let mut out = String::new();
    set(&mut out, "blocked4", "ipv4_addr", &blocked4);
    set(&mut out, "blocked6", "ipv6_addr", &blocked6);
    // Before iptables' filter table (priority 0), whose rules still apply
    // to what passes here: the SSH rate limit is there.
    out.push_str(
        "\tchain input {\n\
         \t\ttype filter hook input priority filter - 10; policy drop;\n\
         \t\tiifname \"lo\" accept\n\
         \t\tct direction reply ct state established,related accept\n\
         \t\tct state related accept\n\
         \t\tct state invalid drop\n",
    );
    // What IPv4 and IPv6 themselves need: errors, ping, neighbor and
    // router discovery, and address leases.
    out.push_str(
        "\t\ticmp type { destination-unreachable, time-exceeded, parameter-problem } accept\n\
         \t\ticmpv6 type { destination-unreachable, packet-too-big, time-exceeded, parameter-problem, \
         nd-router-solicit, nd-router-advert, nd-neighbor-solicit, nd-neighbor-advert, \
         mld-listener-query, mld-listener-report, mld-listener-done, mld2-listener-report } accept\n\
         \t\ticmp type echo-request limit rate 20/second burst 40 packets accept\n\
         \t\ticmpv6 type echo-request limit rate 20/second burst 40 packets accept\n\
         \t\tudp sport 67 udp dport 68 accept\n\
         \t\tip6 saddr fe80::/10 udp sport 547 udp dport 546 accept\n",
    );
    // SSH comes before the blocked addresses, so nothing the panel sends
    // can keep anyone from it.
    if !ssh_ports.is_empty() {
        let _ = writeln!(out, "\t\ttcp dport {{ {ssh} }} accept");
    }
    if !blocked4.is_empty() {
        out.push_str("\t\tip saddr @blocked4 drop\n");
    }
    if !blocked6.is_empty() {
        out.push_str("\t\tip6 saddr @blocked6 drop\n");
    }
    let _ = writeln!(out, "\t\ttcp dport {{ {web} }} accept");
    out.push_str("\t\tudp dport 443 accept\n");
    for rule in &rules.allow {
        allow(&mut out, rule);
    }
    out.push_str("\t}\n");
    out
}

fn allow(out: &mut String, rule: &AllowRule) {
    let what = format!("{} dport {}", rule.transport.as_str(), ports(&rule.ports));
    if rule.from.is_empty() {
        let _ = writeln!(out, "\t\t{what} accept");
        return;
    }
    let (v4, v6) = by_family(&rule.from);
    for (family, nets) in [("ip", v4), ("ip6", v6)] {
        if !nets.is_empty() {
            let _ = writeln!(
                out,
                "\t\t{family} saddr {{ {} }} {what} accept",
                list(&nets)
            );
        }
    }
}

fn set(out: &mut String, name: &str, kind: &str, nets: &[IpNet]) {
    if nets.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "\tset {name} {{\n\t\ttype {kind}\n\t\tflags interval\n\t\telements = {{ {} }}\n\t}}",
        list(nets)
    );
}

/// IPv4 and IPv6 networks apart, without those inside another one: nft
/// refuses overlapping elements.
fn by_family(nets: &[IpNet]) -> (Vec<IpNet>, Vec<IpNet>) {
    let mut sorted = nets.to_vec();
    sorted.sort_by_key(|n| (n.prefix(), n.addr()));
    let mut kept: Vec<IpNet> = Vec::new();
    for net in sorted {
        if !kept.iter().any(|k| k.contains(&net)) {
            kept.push(net);
        }
    }
    kept.into_iter().partition(IpNet::is_ipv4)
}

fn ports(range: &PortRange) -> String {
    range.to_string()
}

fn list(nets: &[IpNet]) -> String {
    let all: Vec<String> = nets.iter().map(IpNet::to_string).collect();
    all.join(", ")
}

fn join(ports: &[u16]) -> String {
    let all: Vec<String> = ports.iter().map(u16::to_string).collect();
    all.join(", ")
}

/// FNV-1a: tells two scripts apart. It is no defense against root.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_protocol::{BlockRule, RuleNote, Transport};

    fn net(raw: &str) -> IpNet {
        IpNet::parse(raw).unwrap()
    }

    fn rule(transport: Transport, first: u16, last: u16, from: &[&str]) -> AllowRule {
        AllowRule {
            transport,
            ports: PortRange { first, last },
            from: from.iter().map(|n| net(n)).collect(),
            note: RuleNote::parse("} accept # canary").unwrap(),
        }
    }

    fn block(raw: &str) -> BlockRule {
        BlockRule {
            net: net(raw),
            note: RuleNote::parse("canary").unwrap(),
        }
    }

    #[test]
    fn an_empty_rule_set_keeps_ssh_and_the_web_open() {
        let s = build(&FirewallRules::default(), &[22, 2222]);
        assert!(s.text.contains("policy drop;"));
        assert!(s.text.contains("tcp dport { 22, 2222 } accept"));
        assert!(s.text.contains("tcp dport { 80, 443 } accept"));
        assert!(!s.text.contains("@blocked"));
        assert_eq!(listed_mark(&s.text), Some(s.mark.as_str()));
    }

    #[test]
    fn ssh_comes_before_the_blocked_addresses() {
        let rules = FirewallRules {
            enabled: true,
            allow: vec![],
            block: vec![block("198.51.100.0/24"), block("2001:db8::/32")],
        };
        let text = build(&rules, &[22]).text;
        let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s} is missing"));
        assert!(at("tcp dport { 22 } accept") < at("ip saddr @blocked4 drop"));
        assert!(at("ip saddr @blocked4 drop") < at("tcp dport { 80, 443 }"));
        assert!(at("ip6 saddr @blocked6 drop") < at("tcp dport { 80, 443 }"));
    }

    #[test]
    fn open_connections_from_outside_are_checked_again() {
        let text = build(&FirewallRules::default(), &[22]).text;
        for line in text.lines().filter(|l| l.contains("established")) {
            assert!(line.contains("ct direction reply"), "{line}");
        }
    }

    #[test]
    fn rules_become_ports_and_addresses_only() {
        let rules = FirewallRules {
            enabled: true,
            allow: vec![
                rule(Transport::Udp, 51820, 51820, &[]),
                rule(
                    Transport::Tcp,
                    8000,
                    8010,
                    &["203.0.113.0/24", "203.0.113.7", "2001:db8::1"],
                ),
            ],
            block: vec![block("10.1.0.0/16"), block("10.0.0.0/8")],
        };
        let text = build(&rules, &[22]).text;
        assert!(text.contains("\t\tudp dport 51820 accept\n"));
        assert!(text.contains("\t\tip saddr { 203.0.113.0/24 } tcp dport 8000-8010 accept\n"));
        assert!(text.contains("\t\tip6 saddr { 2001:db8::1 } tcp dport 8000-8010 accept\n"));
        assert!(text.contains("elements = { 10.0.0.0/8 }"));
        assert!(!text.contains("canary"), "notes stay out of the script");
    }

    #[test]
    fn the_mark_follows_the_rules() {
        let a = build(&FirewallRules::default(), &[22]);
        let b = build(&FirewallRules::default(), &[2222]);
        assert_ne!(a.mark, b.mark);
        assert_eq!(a, build(&FirewallRules::default(), &[22]));
        assert_eq!(listed_mark("table inet keelhost {\n}\n"), None);
        assert_eq!(listed_mark("\tcomment \"someone else\"\n"), None);
    }
}
