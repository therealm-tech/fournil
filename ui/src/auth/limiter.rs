//! How often a password may fail: per account and per client address, each over a sliding
//! window. Held in memory: a restart forgets it, and each `fournil ui` process counts alone.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};

use jiff::{SignedDuration, Timestamp};

/// The failures an account takes within [`WINDOW`] before its logins wait.
pub const PER_ACCOUNT: usize = 5;
/// The failures one client address makes within [`WINDOW`], whatever the accounts, before its
/// logins wait.
pub const PER_ADDRESS: usize = 20;
pub const WINDOW: SignedDuration = SignedDuration::from_mins(15);
/// Past this many keys, those with no failure left in the window are dropped.
const PRUNE_ABOVE: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    /// The email asked for, lowercased: an email of no account counts alike, so that the
    /// limit tells nothing about which exist.
    Account(String),
    /// An IPv4 address, or the /64 of an IPv6 one, which one host usually holds whole.
    Address(IpAddr),
}

fn address_key(ip: IpAddr) -> Key {
    match ip {
        IpAddr::V4(_) => Key::Address(ip),
        IpAddr::V6(v6) => {
            let mut segments = v6.segments();
            segments[4..].fill(0);
            Key::Address(IpAddr::from(segments))
        }
    }
}

#[derive(Debug, Default)]
pub struct Limiter {
    failures: Mutex<HashMap<Key, VecDeque<Timestamp>>>,
}

impl Limiter {
    fn keys(email: &str, ip: Option<IpAddr>) -> impl Iterator<Item = (Key, usize)> {
        std::iter::once((Key::Account(email.to_lowercase()), PER_ACCOUNT))
            .chain(ip.map(|ip| (address_key(ip), PER_ADDRESS)))
    }

    /// How long a login for `email` from `ip` must wait, `None` when it may go ahead.
    pub fn wait(&self, email: &str, ip: Option<IpAddr>, now: Timestamp) -> Option<SignedDuration> {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        Self::keys(email, ip)
            .filter_map(|(key, limit)| {
                let times = failures.get_mut(&key)?;
                times.retain(|at| *at + WINDOW > now);
                (times.len() >= limit).then(|| times[times.len() - limit] + WINDOW - now)
            })
            .max()
    }

    pub fn fail(&self, email: &str, ip: Option<IpAddr>, now: Timestamp) {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        if failures.len() > PRUNE_ABOVE {
            failures.retain(|_, times| times.back().is_some_and(|at| *at + WINDOW > now));
        }
        for (key, limit) in Self::keys(email, ip) {
            let times = failures.entry(key).or_default();
            times.push_back(now);
            while times.len() > limit {
                times.pop_front();
            }
        }
    }

    /// Forgets the account's failures once its password is proved; the address keeps its own.
    pub fn succeed(&self, email: &str) {
        self.failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&Key::Account(email.to_lowercase()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Timestamp {
        "2026-12-19T10:00:00Z".parse().unwrap()
    }

    fn ip(value: &str) -> Option<IpAddr> {
        value.parse().ok()
    }

    fn failed(limiter: &Limiter, email: &str, address: &str, times: usize) {
        for _ in 0..times {
            limiter.fail(email, ip(address), now());
        }
    }

    #[test]
    fn lets_an_account_fail_four_times_then_makes_it_wait_the_window() {
        let limiter = Limiter::default();
        failed(&limiter, "ada@acme.example", "192.0.2.1", PER_ACCOUNT - 1);
        let before = limiter.wait("ada@acme.example", ip("192.0.2.1"), now());

        limiter.fail("Ada@acme.example", ip("192.0.2.2"), now());

        assert_eq!(before, None);
        assert_eq!(
            limiter.wait("ADA@acme.example", ip("192.0.2.3"), now()),
            Some(WINDOW)
        );
    }

    #[test]
    fn lets_the_account_in_again_once_its_failures_leave_the_window() {
        let limiter = Limiter::default();
        failed(&limiter, "ada@acme.example", "192.0.2.1", PER_ACCOUNT);

        let waited = limiter.wait("ada@acme.example", ip("192.0.2.1"), now() + WINDOW);

        assert_eq!(waited, None);
    }

    #[test]
    fn makes_an_address_wait_after_failures_across_accounts() {
        let limiter = Limiter::default();
        for i in 0..PER_ADDRESS {
            limiter.fail(&format!("user{i}@acme.example"), ip("192.0.2.1"), now());
        }

        let waited = limiter.wait("new@acme.example", ip("192.0.2.1"), now());

        assert_eq!(waited, Some(WINDOW));
    }

    #[test]
    fn counts_an_ipv6_slash_64_as_one_address() {
        let limiter = Limiter::default();
        for i in 0..PER_ADDRESS {
            limiter.fail(
                &format!("user{i}@acme.example"),
                ip(&format!("2001:db8::{i:x}")),
                now(),
            );
        }

        let waited = limiter.wait("new@acme.example", ip("2001:db8::ffff:1"), now());

        assert_eq!(waited, Some(WINDOW));
    }

    #[test]
    fn a_proved_password_clears_the_account_but_not_the_address() {
        let limiter = Limiter::default();
        failed(&limiter, "ada@acme.example", "192.0.2.1", PER_ACCOUNT);

        limiter.succeed("ada@acme.example");

        assert_eq!(
            limiter.wait("ada@acme.example", ip("192.0.2.9"), now()),
            None
        );
    }
}
