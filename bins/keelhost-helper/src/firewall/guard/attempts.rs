//! Counts failed logins per address and decides whom to block (ADR-0028).
//! Time comes from the log lines, so reading old lines again after a
//! restart gives the same result.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::time::Duration;

use super::log::{Login, Outcome};

/// This many failures within [`WINDOW`] get an address blocked.
pub(super) const LIMIT: usize = 10;
pub(super) const WINDOW: Duration = Duration::from_secs(10 * 60);
/// The first time, and again within [`REPEAT_WINDOW`] of the last time.
pub(super) const FIRST_BLOCK: Duration = Duration::from_secs(60 * 60);
pub(super) const REPEAT_BLOCK: Duration = Duration::from_secs(24 * 60 * 60);
const REPEAT_WINDOW: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Addresses with a successful login this recently are never blocked.
pub(super) const TRUSTED_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Bounds the memory a flood of addresses can take.
const MAX_TRACKED: usize = 4096;

/// What gets counted and blocked: one IPv4 address, or an IPv6 /64, since
/// one machine usually has all of a /64 to itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Source(IpAddr);

impl Source {
    pub(super) fn of(address: IpAddr) -> Self {
        Self(match address.to_canonical() {
            IpAddr::V4(a) => a.into(),
            IpAddr::V6(a) => Ipv6Addr::from(u128::from(a) >> 64 << 64).into(),
        })
    }

    /// The address, or the first one of the /64.
    pub(super) fn address(self) -> IpAddr {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Block(Source, Duration),
    /// A login worked from here, so a block has to go.
    Release(Source),
}

/// Seconds since the Unix epoch.
type Time = u64;

#[derive(Debug, Default)]
pub(super) struct Attempts {
    /// Time and port of each failure, oldest first.
    failures: HashMap<Source, VecDeque<(Time, u16)>>,
    trusted: HashMap<Source, Time>,
    /// When each block began and ends.
    blocked: HashMap<Source, (Time, Time)>,
}

impl Attempts {
    /// Notes a login that worked, however long ago.
    pub(super) fn trust(&mut self, from: IpAddr, at: Time) {
        let source = Source::of(from);
        make_room(&mut self.trusted, source, |t| *t);
        let last = self.trusted.entry(source).or_default();
        *last = at.max(*last);
    }

    pub(super) fn note(&mut self, login: Login, at: Time) -> Option<Verdict> {
        let source = Source::of(login.from);
        if login.outcome == Outcome::Accepted {
            self.trust(login.from, at);
            self.failures.remove(&source);
            return Some(Verdict::Release(source));
        }
        let recent = |t: Time, within: Duration| at.saturating_sub(t) <= within.as_secs();
        if login.from.is_loopback()
            || (self.trusted.get(&source)).is_some_and(|t| recent(*t, TRUSTED_FOR))
            // Connections from before the block may go on failing.
            || (self.blocked.get(&source)).is_some_and(|(_, end)| at < *end)
        {
            return None;
        }
        make_room(&mut self.failures, source, |f| {
            f.back().map_or(0, |(t, _)| *t)
        });
        let failures = self.failures.entry(source).or_default();
        while failures.front().is_some_and(|(t, _)| !recent(*t, WINDOW)) {
            failures.pop_front();
        }
        // One connection that gives up after wrong passwords has already
        // been counted for each of them.
        if login.outcome == Outcome::GaveUp && failures.iter().any(|(_, p)| *p == login.port) {
            return None;
        }
        failures.push_back((at, login.port));
        if failures.len() < LIMIT {
            return None;
        }
        self.failures.remove(&source);
        make_room(&mut self.blocked, source, |(began, _)| *began);
        let time = match self.blocked.get(&source) {
            Some((began, _)) if recent(*began, REPEAT_WINDOW) => REPEAT_BLOCK,
            _ => FIRST_BLOCK,
        };
        self.blocked.insert(source, (at, at + time.as_secs()));
        Some(Verdict::Block(source, time))
    }

    /// Someone took the block off by hand: start over.
    pub(super) fn forgive(&mut self, source: Source) {
        self.failures.remove(&source);
        self.blocked.remove(&source);
    }
}

/// Drops the oldest entry of a full map before `new` goes in.
fn make_room<V>(map: &mut HashMap<Source, V>, new: Source, time: impl Fn(&V) -> Time) {
    if map.len() >= MAX_TRACKED
        && !map.contains_key(&new)
        && let Some(oldest) = map.iter().min_by_key(|(_, v)| time(v)).map(|(k, _)| *k)
    {
        map.remove(&oldest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Time = 1_800_000_000;

    fn login(from: &str, port: u16, outcome: Outcome) -> Login {
        Login {
            from: from.parse().unwrap(),
            port,
            outcome,
        }
    }

    /// `n` wrong passwords, one per second on one connection each.
    fn guess(a: &mut Attempts, from: &str, n: usize, at: Time) -> Vec<Verdict> {
        (0..n)
            .filter_map(|i| {
                let port = 1000 + u16::try_from(i).unwrap();
                a.note(login(from, port, Outcome::Refused), at + i as u64)
            })
            .collect()
    }

    fn source(address: &str) -> Source {
        Source::of(address.parse().unwrap())
    }

    #[test]
    fn ten_failures_in_ten_minutes_block_for_an_hour_then_a_day() {
        let mut a = Attempts::default();
        let bad = "203.0.113.9";
        assert!(guess(&mut a, bad, LIMIT - 1, NOW).is_empty());
        let last = login(bad, 1, Outcome::Refused);
        let verdict = a.note(last, NOW + 60);
        assert_eq!(verdict, Some(Verdict::Block(source(bad), FIRST_BLOCK)));
        // What still fails on open connections does not count.
        assert!(guess(&mut a, bad, 50, NOW + 61).is_empty());
        // After the hour the count starts over; the next time costs a day.
        assert!(guess(&mut a, bad, LIMIT - 1, NOW + 4000).is_empty());
        let verdict = a.note(last, NOW + 4100);
        assert_eq!(verdict, Some(Verdict::Block(source(bad), REPEAT_BLOCK)));
    }

    #[test]
    fn slow_failures_and_other_addresses_do_not_add_up() {
        let mut a = Attempts::default();
        for i in 0..100 {
            let at = NOW + i * (WINDOW.as_secs() / 5);
            assert_eq!(a.note(login("203.0.113.9", 1, Outcome::Refused), at), None);
        }
        for i in 0..=255 {
            let from = format!("198.51.100.{i}");
            assert!(guess(&mut a, &from, LIMIT - 1, NOW).is_empty());
        }
    }

    #[test]
    fn a_connection_that_gives_up_counts_once() {
        let mut a = Attempts::default();
        // Three wrong passwords, then sshd's closing line: three failures.
        for port in 1..=3 {
            for _ in 0..3 {
                assert_eq!(
                    a.note(login("203.0.113.9", port, Outcome::Refused), NOW),
                    None
                );
            }
            assert_eq!(
                a.note(login("203.0.113.9", port, Outcome::GaveUp), NOW),
                None
            );
        }
        // Only keys are allowed: the closing line is all there is.
        let verdict = a.note(login("203.0.113.9", 4, Outcome::GaveUp), NOW);
        assert_eq!(
            verdict,
            Some(Verdict::Block(source("203.0.113.9"), FIRST_BLOCK))
        );
    }

    #[test]
    fn whoever_logged_in_before_is_not_blocked() {
        let mut a = Attempts::default();
        let owner = "192.0.2.10";
        a.trust(owner.parse().unwrap(), NOW - TRUSTED_FOR.as_secs());
        assert!(guess(&mut a, owner, 50, NOW - 100).is_empty());
        // A month without a login later, the address may be someone else's.
        assert_eq!(guess(&mut a, owner, LIMIT, NOW + 100).len(), 1);
        // Logging in, over a connection from before the block, lifts it.
        let verdict = a.note(login(owner, 9, Outcome::Accepted), NOW + 200);
        assert_eq!(verdict, Some(Verdict::Release(source(owner))));
        assert!(guess(&mut a, owner, 50, NOW + 300).is_empty());
        assert!(guess(&mut a, "127.0.0.1", 50, NOW).is_empty());
        assert!(guess(&mut a, "::1", 50, NOW).is_empty());
    }

    #[test]
    fn ipv6_counts_by_the_network() {
        let mut a = Attempts::default();
        let mut verdicts = Vec::new();
        for i in 0..LIMIT {
            let from = format!("2001:db8:0:1:{i:x}::1");
            verdicts.extend(a.note(login(&from, 1, Outcome::Refused), NOW));
        }
        let net = source("2001:db8:0:1::");
        assert_eq!(verdicts, [Verdict::Block(net, FIRST_BLOCK)]);
        assert_ne!(net, source("2001:db8:0:2::1"));
        assert_eq!(source("::ffff:203.0.113.9"), source("203.0.113.9"));
    }

    #[test]
    fn a_flood_of_addresses_stays_within_bounds() {
        let mut a = Attempts::default();
        for i in 0..(MAX_TRACKED as u32 + 500) {
            let from = IpAddr::V4((0x0b00_0000 + i).into());
            a.note(
                login(&from.to_string(), 1, Outcome::Refused),
                NOW + u64::from(i),
            );
        }
        assert_eq!(a.failures.len(), MAX_TRACKED);
        assert!(!a.failures.contains_key(&source("11.0.0.0")));
    }
}
