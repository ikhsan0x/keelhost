//! Sends real packets through the firewall the helper loads with the real
//! `nft`. The server is this process's own network namespace, the owner
//! and a stranger live in namespaces of their own. Ignored by default:
//!
//!   cargo test -p keelhost-tests --test firewall_network --no-run
//!   sudo unshare --net target/debug/deps/firewall_network-<hash> --ignored
//!
//! Without IPv6 in the kernel only IPv4 is tested, unless
//! `KEELHOST_TEST_IPV6=1` says that IPv6 has to be there. CI does all this
//! with sudo and `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER`.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use keelhost_helper::firewall::{Firewall, FirewallConfig};
use keelhost_tests::{fake_firewall, sshd_says, wrong_passwords};
use kh_protocol::{
    AllowRule, ApplyFirewall, BlockRule, FirewallRules, FirewallState, IpNet, PortRange, RuleNote,
    Transport,
};

const TRIAL: Duration = Duration::from_secs(4);

fn sh(line: &str) -> String {
    let out = Command::new("sh").args(["-euc", line]).output().unwrap();
    assert!(
        out.status.success(),
        "{line}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn ipv6() -> bool {
    let there = Path::new("/proc/self/net/if_inet6").exists();
    let wanted = std::env::var("KEELHOST_TEST_IPV6").as_deref() == Ok("1");
    assert!(there || !wanted, "this kernel has no IPv6");
    there
}

/// Another machine: a network namespace on a cable to the server.
struct Machine {
    name: String,
    server4: &'static str,
    server6: &'static str,
}

impl Machine {
    /// `net` is the third part of the network's address.
    fn plug_in(net: u8, server4: &'static str, server6: &'static str) -> Self {
        let name = format!("kh-test-{}-{net}", std::process::id());
        sh(&format!(
            "ip netns add {name}
             ip link add kh{net} type veth peer name eth0 netns {name}
             ip addr add {server4}/24 dev kh{net}
             ip link set kh{net} up
             ip -n {name} addr add 10.77.{net}.2/24 dev eth0
             ip -n {name} link set lo up
             ip -n {name} link set eth0 up"
        ));
        if ipv6() {
            sh(&format!(
                "ip -6 addr add {server6}/64 dev kh{net} nodad
                 ip -n {name} -6 addr add fd77:{net}::2/64 dev eth0 nodad"
            ));
        }
        Machine {
            name,
            server4,
            server6,
        }
    }

    /// Runs `code` as Python in the machine's namespace and returns what
    /// it prints.
    fn python(&self, code: &str) -> Command {
        let mut c = Command::new("ip");
        c.args(["netns", "exec", &self.name, "python3", "-Ic", code]);
        c.stdin(Stdio::null());
        c
    }

    /// True when a new connection gets an answer.
    fn reaches(&self, address: &str, port: u16) -> bool {
        let code = format!(
            "import socket\ns = socket.create_connection(('{address}', {port}), 1)\n\
             s.settimeout(1)\ns.sendall(b'x')\nassert s.recv(1) == b'x'"
        );
        let out = self.python(&code).stderr(Stdio::null()).status();
        out.unwrap().success()
    }

    fn reaches4(&self, port: u16) -> bool {
        self.reaches(self.server4, port)
    }

    /// What IPv4 says when there is no IPv6 to ask.
    fn reaches6(&self, port: u16) -> bool {
        if ipv6() {
            self.reaches(self.server6, port)
        } else {
            self.reaches4(port)
        }
    }

    fn reaches_udp(&self, port: u16) -> bool {
        let code = format!(
            "import socket\ns = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)\n\
             s.settimeout(1)\ns.sendto(b'x', ('{}', {port}))\nassert s.recv(1) == b'x'",
            self.server4
        );
        let out = self.python(&code).stderr(Stdio::null()).status();
        out.unwrap().success()
    }

    fn pings(&self, address: &str) -> bool {
        let line = format!("ip netns exec {} ping -c1 -W1 {address}", self.name);
        let out = Command::new("sh").args(["-c", &line]).output().unwrap();
        out.status.success()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = Command::new("ip")
            .args(["netns", "del", &self.name])
            .status();
    }
}

/// Answers every byte on `port`, like a program somebody left running.
fn serve(port: u16) {
    let any = if ipv6() {
        SocketAddr::from(([0u16; 8], port))
    } else {
        SocketAddr::from(([0u8; 4], port))
    };
    let listener = TcpListener::bind(any).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            std::thread::spawn(move || echo(stream.unwrap()));
        }
    });
}

fn echo(mut s: TcpStream) {
    let mut buf = [0u8; 64];
    while let Ok(n) = s.read(&mut buf) {
        if n == 0 || s.write_all(&buf[..n]).is_err() {
            return;
        }
    }
}

fn serve_udp(port: u16) {
    let socket = UdpSocket::bind(("0.0.0.0", port)).unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 64];
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            let _ = socket.send_to(&buf[..n], from);
        }
    });
}

fn note() -> RuleNote {
    RuleNote::default()
}

fn allow(transport: Transport, port: u16, from: &[&str]) -> AllowRule {
    AllowRule {
        transport,
        ports: PortRange::single(port),
        from: from.iter().map(|n| IpNet::parse(n).unwrap()).collect(),
        note: note(),
    }
}

fn block(net: &str) -> BlockRule {
    BlockRule {
        net: IpNet::parse(net).unwrap(),
        note: note(),
    }
}

struct Server {
    firewall: std::sync::Arc<Firewall>,
    dir: tempfile::TempDir,
}

impl Server {
    fn start() -> Self {
        // Never the machine's own network: a fresh namespace has only `lo`.
        let devices = std::fs::read_to_string("/proc/self/net/dev").unwrap();
        let mut names = devices.lines().filter_map(|l| l.split_once(':'));
        assert!(
            names.all(|(name, _)| name.trim() == "lo"),
            "run this under `unshare --net`, see above"
        );
        sh("ip link set lo up");
        let dir = tempfile::tempdir().unwrap();
        let real = FirewallConfig::new(PathBuf::new());
        let firewall = std::sync::Arc::new(Firewall::new(FirewallConfig {
            nft: real.nft,
            proc_net: real.proc_net,
            trial: TRIAL,
            check_every: Duration::from_millis(200),
            ..fake_firewall(dir.path().join("tools"))
        }));
        let watch = std::sync::Arc::clone(&firewall);
        std::thread::spawn(move || watch.watch());
        sshd_says(&dir.path().join("tools"), "journal", 0, &[]);
        let watch = std::sync::Arc::clone(&firewall);
        std::thread::spawn(move || watch.guard.watch());
        Server { firewall, dir }
    }

    fn apply(&self, allow: Vec<AllowRule>, block: Vec<BlockRule>) -> FirewallState {
        let base = self.firewall.status().unwrap().revision;
        let rules = FirewallRules {
            enabled: true,
            allow,
            block,
        };
        let state = self.firewall.apply(&ApplyFirewall { base, rules }).unwrap();
        assert!(state.loaded);
        state
    }

    fn save(&self, allow: Vec<AllowRule>, block: Vec<BlockRule>) {
        let trial = self.apply(allow, block).trial.unwrap().trial;
        self.firewall.confirm(trial).unwrap();
    }
}

/// One test for everything: it owns the namespace's only firewall.
#[test]
#[ignore = "needs root, ip, nft, ping and python3 in a fresh network namespace; see the file's head"]
fn packets_meet_the_firewall() {
    let server = Server::start();
    let owner = Machine::plug_in(1, "10.77.1.1", "fd77:1::1");
    let stranger = Machine::plug_in(2, "10.77.2.1", "fd77:2::1");
    for port in [22, 80, 443, 2222, 3000, 5432] {
        serve(port);
    }
    serve_udp(5000);
    assert!(
        owner.reaches4(3000) && stranger.reaches6(5432),
        "no firewall yet"
    );

    an_open_connection_shows_a_lockout(&server, &owner);

    // Turned on, only SSH and the web answer, over IPv4 and IPv6.
    server.save(vec![], vec![]);
    for port in [22, 80, 443] {
        assert!(stranger.reaches4(port) && stranger.reaches6(port), "{port}");
    }
    for port in [2222, 3000, 5432] {
        assert!(!stranger.reaches4(port), "{port}");
        assert!(!stranger.reaches6(port), "{port}");
    }
    assert!(!stranger.reaches_udp(5000));
    assert!(stranger.pings("10.77.2.1"));
    assert!(!ipv6() || stranger.pings("fd77:2::1"));
    // The server itself still reaches out, and talks to itself.
    let mut local = TcpStream::connect(("127.0.0.1", 3000)).unwrap();
    local.write_all(b"x").unwrap();
    local.read_exact(&mut [0u8]).unwrap();
    let listening = server.firewall.status().unwrap().listening;
    assert!(listening.iter().any(|l| l.port == 5432));

    // An opened port answers exactly those it was opened for.
    let rules = vec![
        allow(Transport::Tcp, 5432, &["10.77.1.0/24", "fd77:1::2"]),
        allow(Transport::Udp, 5000, &[]),
    ];
    server.save(rules.clone(), vec![]);
    assert!(owner.reaches4(5432) && owner.reaches6(5432));
    assert!(!stranger.reaches4(5432) && !stranger.reaches6(5432));
    assert!(stranger.reaches_udp(5000));

    // A blocked address loses the web and opened ports, never SSH.
    server.save(
        rules.clone(),
        vec![block("10.77.2.2"), block("fd77:2::/64")],
    );
    assert!(!stranger.reaches4(443) && !stranger.reaches6(80));
    assert!(!stranger.reaches_udp(5000));
    assert!(stranger.reaches4(22) && stranger.reaches6(22));
    assert!(owner.reaches4(443) && owner.reaches6(80));

    // Off again, everything answers as before.
    let base = server.firewall.status().unwrap().revision;
    let rules = FirewallRules::default();
    let off = server.firewall.apply(&ApplyFirewall { base, rules });
    let trial = off.unwrap().trial.unwrap().trial;
    server.firewall.confirm(trial).unwrap();
    assert!(stranger.reaches4(3000) && stranger.reaches6(443));

    guessing_passwords_closes_ssh_for_the_guesser(&server, &owner, &stranger);
}

/// Works with the firewall off too.
fn guessing_passwords_closes_ssh_for_the_guesser(
    server: &Server,
    owner: &Machine,
    stranger: &Machine,
) {
    let guard = &server.firewall.guard;
    let tools = server.dir.path().join("tools");
    // Open before the block: it goes on, so nobody is thrown out.
    let code = format!(
        "import socket, time\ns = socket.create_connection(('{}', 22), 2)\n\
         s.settimeout(1)\ntime.sleep(3)\ns.sendall(b'x')\nassert s.recv(1) == b'x'",
        stranger.server4
    );
    let mut open = stranger.python(&code).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    sshd_says(&tools, "journal", 0, &wrong_passwords("10.77.2.2", 10));
    // Another address of the same /64.
    sshd_says(&tools, "journal", 0, &wrong_passwords("fd77:2::abc", 10));
    let end = Instant::now() + Duration::from_secs(5);
    while guard.status().unwrap().total < 2 {
        assert!(Instant::now() < end, "nobody was blocked");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!stranger.reaches4(22) && !stranger.reaches6(22));
    assert!(stranger.reaches4(443) && stranger.reaches6(80));
    assert!(owner.reaches4(22) && owner.reaches6(22));
    assert!(open.wait().unwrap().success(), "open connections go on");
    let state = guard.status().unwrap();
    let nets: Vec<String> = state.blocked.iter().map(|b| b.net.to_string()).collect();
    assert_eq!(nets.len(), 2, "{nets:?}");
    assert!(nets.contains(&"10.77.2.2".to_owned()) && nets.contains(&"fd77:2::/64".to_owned()));
    assert!((3500..=3600).contains(&state.blocked[0].seconds_left));

    for net in nets {
        guard.release(IpNet::parse(&net).unwrap()).unwrap();
    }
    assert!(stranger.reaches4(22) && stranger.reaches6(22));
    guard.set(false).unwrap();
    assert!(!sh("nft list ruleset").contains("keelhost_ssh"));
}

/// The owner's tunnel runs over port 2222, but the server names 22: the
/// worst case, a firewall that is about to lock its owner out. The open
/// connection must stall at once, so no confirmation can get through it,
/// and must work again after the helper's own undo.
fn an_open_connection_shows_a_lockout(server: &Server, owner: &Machine) {
    // Prints how long each answer took, one line per byte sent.
    let code = format!(
        "import socket, time\ns = socket.create_connection(('{}', 2222), 2)\n\
         s.settimeout(20)\nend = time.time() + 9\n\
         while time.time() < end:\n\
         \x20   t = time.time(); s.sendall(b'x'); assert s.recv(1) == b'x'\n\
         \x20   print(round(time.time() - t, 2), flush=True); time.sleep(0.1)",
        owner.server4
    );
    let tunnel = owner.python(&code).stdout(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let started = Instant::now();
    server.apply(vec![], vec![]);
    let out = tunnel.wait_with_output().unwrap();
    assert!(out.status.success(), "the connection survives the trial");
    let waits: Vec<f64> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect();
    let longest = waits.iter().copied().fold(0.0, f64::max);
    assert!(
        longest >= TRIAL.as_secs_f64() - 1.0,
        "the connection never stalled: {waits:?}"
    );
    assert!(waits.last().unwrap() < &0.5, "it recovered: {waits:?}");
    assert!(started.elapsed() > TRIAL);
    let state = server.firewall.status().unwrap();
    assert!(state.trial.is_none() && !state.rules.enabled);
}
