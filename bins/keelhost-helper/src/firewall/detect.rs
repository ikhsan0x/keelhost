//! What the server itself says: which ports SSH uses, which ports
//! something listens on, and whether ufw is on.
//!
//! The SSH ports never come from a request. If they cannot be found the
//! firewall does not turn on, because a guess could lock the owner out.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::process::{Command, Stdio};

use kh_protocol::{FirewallState, Listening, Transport};

use super::FirewallConfig;

const TCP_ESTABLISHED: u8 = 0x01;
const TCP_LISTEN: u8 = 0x0a;
/// How the kernel shows a UDP socket without a fixed peer.
const UDP_OPEN: u8 = 0x07;

pub(super) fn command(program: &Path) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    c
}

/// Every port SSH logins may arrive on. That is what the server says now,
/// and each port in `known` that is still in use: a new `Port` line in
/// `sshd_config` counts only after sshd restarts, and sessions on the old
/// port go on even then. Closing it earlier would cut the owner off in the
/// middle of the move.
pub(super) fn ssh_ports(config: &FirewallConfig, known: &[u16]) -> Vec<u16> {
    let mut ports = match configured(config) {
        Some(ports) => ports,
        None => return known.to_vec(),
    };
    ports.extend(known.iter().filter(|p| in_use(&config.proc_net, **p)));
    // Today's ports come first, so they are never the ones cut off here.
    let mut seen = BTreeSet::new();
    ports.retain(|p| seen.len() < FirewallState::MAX_SSH_PORTS && seen.insert(*p));
    ports.sort_unstable();
    ports
}

/// What sshd is configured for, and what systemd's `ssh.socket` listens on
/// for it (Ubuntu 24.04). `None` when neither can be read.
fn configured(config: &FirewallConfig) -> Option<Vec<u16>> {
    let mut ports = Vec::new();
    let output = |mut c: Command| {
        c.output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let mut sshd = command(&config.sshd);
    sshd.arg("-T");
    if let Some(text) = output(sshd) {
        ports.extend(sshd_ports(&text));
    }
    let mut socket = command(&config.systemctl);
    socket.args([
        "show",
        "ssh.socket",
        "--property=ActiveState",
        "--property=Listen",
    ]);
    if let Some(text) = output(socket) {
        ports.extend(socket_ports(&text));
    }
    (!ports.is_empty()).then_some(ports)
}

/// `port` and `listenaddress` lines of `sshd -T`.
fn sshd_ports(text: &str) -> Vec<u16> {
    text.lines()
        .filter_map(|l| l.split_once(' '))
        .filter_map(|(key, value)| match key {
            "port" => value.trim().parse().ok(),
            "listenaddress" => after_colon(value.split_whitespace().next()?),
            _ => None,
        })
        .filter(|p| *p != 0)
        .collect()
}

/// `Listen=[::]:22 (Stream)` lines of an active socket unit.
fn socket_ports(text: &str) -> Vec<u16> {
    if !text.lines().any(|l| l.trim() == "ActiveState=active") {
        return Vec::new();
    }
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("Listen="))
        .filter_map(|l| after_colon(l.split_whitespace().next()?))
        .filter(|p| *p != 0)
        .collect()
}

fn after_colon(address: &str) -> Option<u16> {
    address.rsplit_once(':')?.1.parse().ok()
}

/// One line of `/proc/net/{tcp,tcp6,udp,udp6}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Socket {
    local: IpAddr,
    port: u16,
    remote: IpAddr,
    state: u8,
}

fn sockets(proc_net: &Path, table: &str) -> Vec<Socket> {
    std::fs::read_to_string(proc_net.join(table))
        .unwrap_or_default()
        .lines()
        .skip(1)
        .filter_map(parse_socket)
        .collect()
}

fn parse_socket(line: &str) -> Option<Socket> {
    let mut fields = line.split_whitespace().skip(1);
    let (local, port) = parse_address(fields.next()?)?;
    let (remote, _) = parse_address(fields.next()?)?;
    let state = u8::from_str_radix(fields.next()?, 16).ok()?;
    Some(Socket {
        local,
        port,
        remote,
        state,
    })
}

/// `0100007F:1F90`: 32-bit words in the CPU's byte order, then the port.
fn parse_address(raw: &str) -> Option<(IpAddr, u16)> {
    let (addr, port) = raw.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let word = |i: usize| {
        let hex = addr.get(i * 8..i * 8 + 8)?;
        Some(u32::from_str_radix(hex, 16).ok()?.to_ne_bytes())
    };
    let addr = match addr.len() {
        8 => IpAddr::V4(Ipv4Addr::from(word(0)?)),
        32 => {
            let mut all = [0u8; 16];
            for (i, chunk) in all.chunks_exact_mut(4).enumerate() {
                chunk.copy_from_slice(&word(i)?);
            }
            IpAddr::V6(Ipv6Addr::from(all)).to_canonical()
        }
        _ => return None,
    };
    Some((addr, port))
}

/// Ports that can be reached from outside, as far as the program goes.
/// High UDP ports are listed too: one may be the server's own short query,
/// but it may also be a VPN the firewall is about to cut off.
pub(super) fn listening(proc_net: &Path) -> Vec<Listening> {
    let mut found = BTreeSet::new();
    for (table, transport, state) in [
        ("tcp", Transport::Tcp, TCP_LISTEN),
        ("tcp6", Transport::Tcp, TCP_LISTEN),
        ("udp", Transport::Udp, UDP_OPEN),
        ("udp6", Transport::Udp, UDP_OPEN),
    ] {
        for s in sockets(proc_net, table) {
            if s.state == state && !s.local.is_loopback() {
                found.insert((s.port, transport));
            }
        }
    }
    found
        .into_iter()
        .take(FirewallState::MAX_LISTENING)
        .map(|(port, transport)| Listening { transport, port })
        .collect()
}

/// True when a program listens on the port or still has a connection there.
fn in_use(proc_net: &Path, port: u16) -> bool {
    ["tcp", "tcp6"]
        .iter()
        .flat_map(|t| sockets(proc_net, t))
        .any(|s| {
            s.port == port
                && matches!(s.state, TCP_LISTEN | TCP_ESTABLISHED)
                && !s.local.is_loopback()
        })
}

/// True when someone is logged in, or logging in, over one of `ports`
/// from another machine right now.
pub(super) fn ssh_session(proc_net: &Path, ports: &[u16]) -> bool {
    ["tcp", "tcp6"]
        .iter()
        .flat_map(|t| sockets(proc_net, t))
        .any(|s| s.state == TCP_ESTABLISHED && ports.contains(&s.port) && !s.remote.is_loopback())
}

pub(super) fn ufw_active(conf: &Path) -> bool {
    std::fs::read_to_string(conf).is_ok_and(|text| {
        text.lines().any(|l| {
            l.trim()
                .strip_prefix("ENABLED=")
                .is_some_and(|v| v.trim_matches('"').eq_ignore_ascii_case("yes"))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_from_sshd() {
        let text = "port 22\nport 2222\naddressfamily any\nlistenaddress [::]:2022\n\
                    listenaddress 0.0.0.0:2022 rdomain x\nmaxauthtries 3\n";
        assert_eq!(sshd_ports(text), vec![22, 2222, 2022, 2022]);
        assert!(sshd_ports("usage: sshd").is_empty());
    }

    #[test]
    fn ports_from_the_socket_unit() {
        let on = "ActiveState=active\nListen=0.0.0.0:22 (Stream)\nListen=[::]:2200 (Stream)\n";
        assert_eq!(socket_ports(on), vec![22, 2200]);
        assert!(socket_ports(&on.replace("=active", "=inactive")).is_empty());
        assert!(socket_ports("ActiveState=active\nListen=/run/x.sock (Stream)\n").is_empty());
    }

    // Lines as x86-64 and arm64 kernels print them (little endian).
    #[cfg(target_endian = "little")]
    #[test]
    fn proc_net_tables() {
        let dir = tempfile::tempdir().unwrap();
        let head = "  sl  local_address rem_address   st tx_queue\n";
        let v6 = |hex: &str| format!("{hex:0>32}");
        std::fs::write(
            dir.path().join("tcp"),
            format!(
                "{head}   0: 00000000:0016 00000000:0000 0A 0:0\n\
                 \x20  1: 0100007F:2116 00000000:0000 0A 0:0\n\
                 \x20  2: 0A00000A:0016 077100CB:C350 01 0:0\n\
                 \x20  3: 0100007F:14E9 0100007F:C351 01 0:0\n"
            ),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("tcp6"),
            format!(
                "{head}   0: {any}:1538 {any}:0000 0A 0:0\n\
                 \x20  1: {lo}:0050 {any}:0000 0A 0:0\n\
                 \x20  2: 0000000000000000FFFF00000100007F:0051 {any}:0000 0A 0:0\n",
                any = v6("0"),
                lo = v6("1000000"),
            ),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("udp"),
            format!(
                "{head}  10: 00000000:CA6C 00000000:0000 07 0:0\n\
                 \x20 11: 00000000:0202 00000000:0000 07 0:0\n"
            ),
        )
        .unwrap();
        let ports: Vec<(u16, Transport)> = listening(dir.path())
            .iter()
            .map(|l| (l.port, l.transport))
            .collect();
        assert_eq!(
            ports,
            vec![
                (22, Transport::Tcp),
                (514, Transport::Udp),
                (5432, Transport::Tcp),
                (51820, Transport::Udp)
            ]
        );
        assert!(ssh_session(dir.path(), &[22]));
        assert!(!ssh_session(dir.path(), &[2222]));
        // A connection from the server to itself proves nothing.
        assert!(!ssh_session(dir.path(), &[5353]));
        assert!(!ssh_session(&dir.path().join("missing"), &[22]));
    }

    #[test]
    fn ufw_conf() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("ufw.conf");
        assert!(!ufw_active(&conf));
        std::fs::write(&conf, "# ENABLED=yes\nENABLED=no\nLOGLEVEL=low\n").unwrap();
        assert!(!ufw_active(&conf));
        std::fs::write(&conf, "ENABLED=yes\n").unwrap();
        assert!(ufw_active(&conf));
    }
}
