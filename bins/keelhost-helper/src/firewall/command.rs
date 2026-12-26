//! `keelhost-helper firewall load|on|off|status|unblock`: the same firewall without
//! the panel. The boot unit runs `load`; `keel firewall` runs the others
//! for an owner on the server's console, where the panel may be out of
//! reach.

use std::fmt::Write;

use kh_protocol::{AllowRule, FirewallRules, IpNet, SshGuardState};

use super::saved::{self, Saved};
use super::{Firewall, FirewallError, Result, detect};
use crate::invariants;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirewallCommand {
    /// Load the saved rules, early at boot.
    Load,
    /// Turn the firewall on with the saved ports and blocked addresses.
    On,
    /// Turn it off and keep the rules for later.
    Off,
    Status,
    /// Let an address that failed to log in over SSH try again.
    Unblock(IpNet),
}

impl FirewallCommand {
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "load" => Self::Load,
            "on" => Self::On,
            "off" => Self::Off,
            "status" => Self::Status,
            _ => return None,
        })
    }

    /// `unblock <address>`.
    pub fn unblock(address: &str) -> std::result::Result<Self, String> {
        let net = IpNet::parse(address)?;
        invariants::check_ssh_release(&net).map_err(|e| e.to_string())?;
        Ok(Self::Unblock(net))
    }
}

impl Firewall {
    /// Runs one command and returns what to tell the person who typed it.
    pub fn run(&self, command: FirewallCommand) -> Result<String> {
        match command {
            FirewallCommand::Load => {
                self.check()?;
                self.describe()
            }
            FirewallCommand::On => self.turn_on(),
            FirewallCommand::Off => self.turn_off(),
            FirewallCommand::Status => {
                let guard = self.guard.status()?;
                Ok(self.describe()? + &describe_guard(&guard))
            }
            FirewallCommand::Unblock(net) => {
                self.guard.release(net)?;
                Ok(format!("{net} can log in over SSH again.\n"))
            }
        }
    }

    /// There is no trial here, because nobody may be around to confirm it.
    /// Instead the firewall only goes on while someone is logged in over
    /// SSH through a port that stays open: SSH is open to every address, so
    /// the next login works too.
    fn turn_on(&self) -> Result<String> {
        {
            let _files = saved::lock(&self.config.dir)?;
            let saved = Saved::load(&self.config.dir)?;
            let ssh_ports = detect::ssh_ports(&self.config, &saved.ssh_ports);
            if ssh_ports.is_empty() {
                return Err(FirewallError::NoSshPort);
            }
            if !saved.rules.enabled && !detect::ssh_session(&self.config.proc_net, &ssh_ports) {
                return Err(FirewallError::Conflict(format!(
                    "nobody is logged in over SSH on port {}, so it is not certain that you could \
                     log in again; run this from an SSH login, or turn the firewall on in the panel",
                    ports(&ssh_ports)
                )));
            }
            let rules = FirewallRules {
                enabled: true,
                ..saved.rules
            };
            self.load(&rules, &ssh_ports)?;
            Saved {
                revision: saved.revision + 1,
                rules,
                ssh_ports,
            }
            .store(&self.config.dir)?;
        }
        self.describe()
    }

    /// Works without sshd and without the running service, and also when
    /// the saved rules cannot be read: this is the way back in.
    fn turn_off(&self) -> Result<String> {
        let _files = saved::lock(&self.config.dir)?;
        self.load(&FirewallRules::default(), &[])?;
        let saved = match Saved::load(&self.config.dir) {
            Ok(s) => s,
            Err(e) => {
                super::log(&format!("starting over with empty rules: {e}"));
                Saved::default()
            }
        };
        Saved {
            revision: saved.revision + 1,
            rules: FirewallRules {
                enabled: false,
                ..saved.rules
            },
            ..saved
        }
        .store(&self.config.dir)?;
        Ok("The firewall is off. Its rules are kept for when you turn it on again.\n".into())
    }

    fn describe(&self) -> Result<String> {
        let s = self.status()?;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Firewall: {}",
            match (s.rules.enabled, s.loaded) {
                (true, true) => "on",
                (true, false) => "on, but its rules are not loaded",
                (false, _) => "off",
            }
        );
        let _ = writeln!(out, "SSH port: {}", ports(&s.ssh_ports));
        if s.rules.enabled {
            let _ = writeln!(out, "Always open: SSH, 80/tcp, 443/tcp, 443/udp");
        }
        for rule in &s.rules.allow {
            let _ = writeln!(out, "Open: {}", allowed(rule));
        }
        for rule in &s.rules.block {
            let _ = writeln!(out, "Blocked: {}{}", rule.net, noted(rule.note.as_str()));
        }
        if s.ufw {
            let _ = writeln!(
                out,
                "ufw is on as well; an open port also needs a ufw rule."
            );
        }
        Ok(out)
    }
}

fn describe_guard(guard: &SshGuardState) -> String {
    if !guard.enabled {
        return "Blocking after failed SSH logins: off\n".into();
    }
    let mut out = format!("Blocked after failed SSH logins: {}\n", guard.total);
    for b in &guard.blocked {
        let _ = writeln!(
            out,
            "  {} for {} more minutes",
            b.net,
            b.seconds_left.div_ceil(60)
        );
    }
    out
}

fn ports(ports: &[u16]) -> String {
    if ports.is_empty() {
        return "unknown".into();
    }
    let all: Vec<String> = ports.iter().map(u16::to_string).collect();
    all.join(", ")
}

fn allowed(rule: &AllowRule) -> String {
    let from: Vec<String> = rule.from.iter().map(IpNet::to_string).collect();
    let from = if from.is_empty() {
        "everyone".to_owned()
    } else {
        from.join(", ")
    };
    format!(
        "{}/{} for {from}{}",
        rule.ports,
        rule.transport.as_str(),
        noted(rule.note.as_str())
    )
}

fn noted(note: &str) -> String {
    if note.is_empty() {
        String::new()
    } else {
        format!(" ({note})")
    }
}
