//! The nftables table with the blocked addresses (ADR-0028). The kernel
//! keeps the list and ends each block on time, so blocks outlive a restart
//! of the helper and there is nothing to clean up.

use std::fmt::Write;
use std::net::IpAddr;
use std::time::Duration;

use kh_protocol::{IpNet, SshBlock};
use serde_json::Value;

use super::attempts::Source;

/// Apart from `inet keelhost`: blocks also work while the host firewall is
/// off, and replacing its rules never empties this list.
pub(super) const TABLE: &str = "inet keelhost_ssh";
const COMMENT: &str = "keelhost:";

/// Puts the rules in place and keeps the addresses that are blocked. Only
/// new connections are dropped: a login that is open goes on, and so does
/// the owner's tunnel to the panel.
pub(super) fn build(ssh_ports: &[u16]) -> String {
    let ports: Vec<String> = ssh_ports.iter().map(u16::to_string).collect();
    let new = format!("tcp dport {{ {} }} ct state new", ports.join(", "));
    let mark = mark(ssh_ports);
    format!(
        "table {TABLE} {{\n\
         \tset ban4 {{\n\t\ttype ipv4_addr\n\t\tsize 65535\n\t\tflags timeout\n\t}}\n\
         \tset ban6 {{\n\t\ttype ipv6_addr\n\t\tsize 65535\n\t\tflags timeout\n\t}}\n\
         \tchain input {{\n\t\ttype filter hook input priority filter - 15; policy accept;\n\t}}\n\
         }}\n\
         flush chain {TABLE} input\n\
         table {TABLE} {{\n\tchain input {{\n\
         \t\t{new} ip saddr @ban4 counter drop comment \"{mark}\"\n\
         \t\t{new} ip6 saddr & ffff:ffff:ffff:ffff:: @ban6 counter drop\n\
         \t}}\n}}\n"
    )
}

/// By this the helper sees whether the rules in the kernel are these.
pub(super) fn mark(ssh_ports: &[u16]) -> String {
    ssh_ports.iter().fold(COMMENT.to_owned(), |mut m, p| {
        let _ = write!(m, "{p}-");
        m
    })
}

/// Removes the table, and does nothing if there is none.
pub(super) fn remove() -> String {
    format!("add table {TABLE}\ndelete table {TABLE}\n")
}

/// Adding first makes the deletion work for an address that is not there.
pub(super) fn unblock(source: Source) -> String {
    let (set, address) = element(source);
    format!(
        "add element {TABLE} {set} {{ {address} }}\ndelete element {TABLE} {set} {{ {address} }}\n"
    )
}

pub(super) fn block(source: Source, time: Duration) -> String {
    let (set, address) = element(source);
    let secs = time.as_secs();
    format!(
        "{}add element {TABLE} {set} {{ {address} timeout {secs}s }}\n",
        unblock(source)
    )
}

fn element(source: Source) -> (&'static str, IpAddr) {
    match source.address() {
        a @ IpAddr::V4(_) => ("ban4", a),
        a @ IpAddr::V6(_) => ("ban6", a),
    }
}

/// What `nft -j list table` says.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Listed {
    pub(super) mark: Option<String>,
    /// Longest wait first, so the newest are near the top.
    pub(super) blocked: Vec<SshBlock>,
}

pub(super) fn parse(text: &str) -> Option<Listed> {
    let all: Value = serde_json::from_str(text).ok()?;
    let mut out = Listed::default();
    for item in all.get("nftables")?.as_array()? {
        if let Some(rule) = item.get("rule")
            && let Some(c) = rule.get("comment").and_then(Value::as_str)
            && c.starts_with(COMMENT)
        {
            out.mark = Some(c.to_owned());
        }
        let elements = item.pointer("/set/elem").and_then(Value::as_array);
        out.blocked
            .extend(elements.into_iter().flatten().filter_map(blocked));
    }
    out.blocked
        .sort_by_key(|b| (std::cmp::Reverse(b.seconds_left), b.net));
    Some(out)
}

/// `{"elem": {"val": "203.0.113.9", "timeout": 3600, "expires": 3521}}`
fn blocked(element: &Value) -> Option<SshBlock> {
    let element = element.get("elem")?;
    let address = element.get("val")?.as_str()?;
    let v6 = address.contains(':');
    let net = IpNet::parse(&format!("{address}/{}", if v6 { 64 } else { 32 })).ok()?;
    let seconds_left = u32::try_from(element.get("expires")?.as_u64()?).ok()?;
    Some(SshBlock { net, seconds_left })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_hold_only_ports_and_addresses() {
        let text = build(&[22, 2222]);
        assert!(text.contains("tcp dport { 22, 2222 } ct state new ip saddr @ban4 counter drop"));
        assert!(text.contains(&mark(&[22, 2222])));
        assert_ne!(mark(&[22, 2222]), mark(&[222, 222]));
        assert!(!text.contains("delete"), "blocked addresses must stay");
        let source = |a: &str| Source::of(a.parse().unwrap());
        assert_eq!(
            block(source("203.0.113.9"), Duration::from_secs(3600)),
            "add element inet keelhost_ssh ban4 { 203.0.113.9 }\n\
             delete element inet keelhost_ssh ban4 { 203.0.113.9 }\n\
             add element inet keelhost_ssh ban4 { 203.0.113.9 timeout 3600s }\n"
        );
        assert!(unblock(source("2001:db8::1")).contains("ban6 { 2001:db8:: }"));
    }

    // As nft 1.0.6 and 1.0.9 print it.
    #[test]
    fn listing() {
        let text = r#"{"nftables": [{"metainfo": {"version": "1.0.9", "json_schema_version": 1}},
            {"table": {"family": "inet", "name": "keelhost_ssh", "handle": 2}},
            {"set": {"family": "inet", "name": "ban4", "table": "keelhost_ssh", "type": "ipv4_addr",
              "handle": 1, "size": 65535, "flags": ["timeout"], "elem": [
                {"elem": {"val": "203.0.113.9", "timeout": 3600, "expires": 100}},
                {"elem": {"val": "198.51.100.7", "timeout": 86400, "expires": 86000}}]}},
            {"set": {"family": "inet", "name": "ban6", "table": "keelhost_ssh", "type": "ipv6_addr",
              "handle": 2, "size": 65535, "flags": ["timeout"], "elem": [
                {"elem": {"val": "2001:db8:0:1::", "timeout": 3600, "expires": 3599}}]}},
            {"rule": {"family": "inet", "table": "keelhost_ssh", "chain": "input", "handle": 4,
              "comment": "keelhost:22-", "expr": []}}]}"#;
        let got = parse(text).unwrap();
        assert_eq!(got.mark.as_deref(), Some(mark(&[22]).as_str()));
        let nets: Vec<String> = got.blocked.iter().map(|b| b.net.to_string()).collect();
        assert_eq!(nets, ["198.51.100.7", "2001:db8:0:1::/64", "203.0.113.9"]);
        assert_eq!(parse("{\"nftables\": []}"), Some(Listed::default()));
        assert_eq!(parse("Error: No such file"), None);
    }
}
