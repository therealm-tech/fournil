//! How often a password may fail: per account from one client address, per account, and
//! per client address, each over a sliding window. Held in memory: a restart forgets it, and each `fournil ui` process counts alone.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};

use jiff::{SignedDuration, Timestamp};

/// The failures an account takes from one client address within [`WINDOW`] before its logins
/// from there wait.
pub const PER_ACCOUNT_AND_ADDRESS: usize = 5;
/// The failures an account takes within [`WINDOW`], whatever the addresses, before every login
/// of it waits: high enough that one address alone cannot lock a person out.
pub const PER_ACCOUNT: usize = 50;
/// The failures one client address makes within [`WINDOW`], whatever the accounts, before its
/// logins wait.
pub const PER_ADDRESS: usize = 20;
pub const WINDOW: SignedDuration = SignedDuration::from_mins(15);
/// Past this many keys, those with no failure left in the window are dropped.
const PRUNE_ABOVE: usize = 10_000;

/// An email lowercased as the database compares it, ASCII letters only, so that no spelling
/// of one account escapes its count.
type Email = String;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    /// An email asked for: one of no account counts alike, so that the limit tells nothing
    /// about which exist.
    Account(Email),
    AccountAndAddress(Email, IpAddr),
    Address(IpAddr),
}

/// An IPv4 address, or the /64 of an IPv6 one, which one host usually holds whole.
fn address(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            let mut segments = v6.segments();
            segments[4..].fill(0);
            IpAddr::from(segments)
        }
    }
}

fn keys(email: &str, ip: Option<IpAddr>) -> Vec<(Key, usize)> {
    let email = email.to_ascii_lowercase();
    let mut keys = vec![(Key::Account(email.clone()), PER_ACCOUNT)];
    if let Some(ip) = ip.map(address) {
        keys.push((Key::AccountAndAddress(email, ip), PER_ACCOUNT_AND_ADDRESS));
        keys.push((Key::Address(ip), PER_ADDRESS));
    }
    keys
}

/// A login let through, counted as a failure until [`Limiter::succeed`] says otherwise: so
/// that logins checked at once cannot all go past the limit.
#[derive(Debug)]
pub struct Attempt {
    keys: Vec<(Key, usize)>,
    at: Timestamp,
}

#[derive(Debug, Default)]
pub struct Limiter {
    failures: Mutex<HashMap<Key, VecDeque<Timestamp>>>,
}

impl Limiter {
    /// Lets a login for `email` from `ip` go ahead, or says how long it must wait.
    ///
    /// # Errors
    ///
    /// The wait, when one of the login's counts is full within [`WINDOW`].
    pub fn attempt(
        &self,
        email: &str,
        ip: Option<IpAddr>,
        now: Timestamp,
    ) -> Result<Attempt, SignedDuration> {
        let keys = keys(email, ip);
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        if failures.len() > PRUNE_ABOVE {
            failures.retain(|_, times| times.back().is_some_and(|at| *at + WINDOW > now));
        }
        let wait = keys
            .iter()
            .filter_map(|(key, limit)| {
                let times = failures.get_mut(key)?;
                times.retain(|at| *at + WINDOW > now);
                (times.len() >= *limit).then(|| times[times.len() - limit] + WINDOW - now)
            })
            .max();
        if let Some(wait) = wait {
            return Err(wait);
        }
        for (key, _) in &keys {
            failures.entry(key.clone()).or_default().push_back(now);
        }
        Ok(Attempt { keys, at: now })
    }

    /// Takes back a login proved right: from where it came, the account's failures go.
    pub fn succeed(&self, attempt: Attempt) {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        for (key, _) in attempt.keys {
            if matches!(key, Key::AccountAndAddress(..)) {
                failures.remove(&key);
            } else if let Some(times) = failures.get_mut(&key)
                && let Some(i) = times.iter().position(|at| *at == attempt.at)
            {
                times.remove(i);
            }
        }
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
            limiter.attempt(email, ip(address), now()).unwrap();
        }
    }

    #[test]
    fn makes_an_account_wait_after_five_failures_from_one_address() {
        let limiter = Limiter::default();
        failed(
            &limiter,
            "ada@acme.example",
            "192.0.2.1",
            PER_ACCOUNT_AND_ADDRESS,
        );

        let waited = limiter.attempt("ADA@acme.example", ip("192.0.2.1"), now());

        assert_eq!(waited.unwrap_err(), WINDOW);
    }

    #[test]
    fn lets_the_account_in_from_another_address_meanwhile() {
        let limiter = Limiter::default();
        failed(
            &limiter,
            "ada@acme.example",
            "192.0.2.1",
            PER_ACCOUNT_AND_ADDRESS,
        );

        let other = limiter.attempt("ada@acme.example", ip("198.51.100.7"), now());

        assert!(other.is_ok());
    }

    #[test]
    fn makes_an_account_wait_after_failures_from_many_addresses() {
        let limiter = Limiter::default();
        for i in 0..PER_ACCOUNT {
            limiter
                .attempt("ada@acme.example", ip(&format!("192.0.2.{i}")), now())
                .unwrap();
        }

        let waited = limiter.attempt("ada@acme.example", ip("198.51.100.7"), now());

        assert_eq!(waited.unwrap_err(), WINDOW);
    }

    #[test]
    fn counts_every_ascii_case_of_an_email_as_one_account() {
        let limiter = Limiter::default();
        failed(
            &limiter,
            "ada@acme.example",
            "192.0.2.1",
            PER_ACCOUNT_AND_ADDRESS - 1,
        );
        limiter
            .attempt("Ada@acme.example", ip("192.0.2.1"), now())
            .unwrap();

        let waited = limiter.attempt("ADA@ACME.EXAMPLE", ip("192.0.2.1"), now());

        assert!(waited.is_err());
    }

    #[test]
    fn lets_the_account_in_again_once_its_failures_leave_the_window() {
        let limiter = Limiter::default();
        failed(
            &limiter,
            "ada@acme.example",
            "192.0.2.1",
            PER_ACCOUNT_AND_ADDRESS,
        );

        let waited = limiter.attempt("ada@acme.example", ip("192.0.2.1"), now() + WINDOW);

        assert!(waited.is_ok());
    }

    #[test]
    fn makes_an_address_wait_after_failures_across_accounts() {
        let limiter = Limiter::default();
        for i in 0..PER_ADDRESS {
            limiter
                .attempt(&format!("user{i}@acme.example"), ip("192.0.2.1"), now())
                .unwrap();
        }

        let waited = limiter.attempt("new@acme.example", ip("192.0.2.1"), now());

        assert_eq!(waited.unwrap_err(), WINDOW);
    }

    #[test]
    fn counts_an_ipv6_slash_64_as_one_address() {
        let limiter = Limiter::default();
        for i in 0..PER_ADDRESS {
            limiter
                .attempt(
                    &format!("user{i}@acme.example"),
                    ip(&format!("2001:db8::{i:x}")),
                    now(),
                )
                .unwrap();
        }

        let waited = limiter.attempt("new@acme.example", ip("2001:db8::ffff:1"), now());

        assert_eq!(waited.unwrap_err(), WINDOW);
    }

    #[test]
    fn counts_a_login_still_being_checked_against_the_limit() {
        let limiter = Limiter::default();
        let pending: Vec<_> = (0..PER_ACCOUNT_AND_ADDRESS)
            .map(|_| limiter.attempt("ada@acme.example", ip("192.0.2.1"), now()))
            .collect();

        let next = limiter.attempt("ada@acme.example", ip("192.0.2.1"), now());

        assert!(pending.iter().all(Result::is_ok));
        assert!(next.is_err());
    }

    #[test]
    fn a_proved_password_clears_the_account_from_its_address() {
        let limiter = Limiter::default();
        failed(
            &limiter,
            "ada@acme.example",
            "192.0.2.1",
            PER_ACCOUNT_AND_ADDRESS - 1,
        );
        let right = limiter
            .attempt("ada@acme.example", ip("192.0.2.1"), now())
            .unwrap();

        limiter.succeed(right);

        let next = (0..PER_ACCOUNT_AND_ADDRESS)
            .map(|_| limiter.attempt("ada@acme.example", ip("192.0.2.1"), now()))
            .collect::<Vec<_>>();
        assert!(next.iter().all(Result::is_ok));
    }
}
