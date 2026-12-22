//! How often something may happen over a sliding window: a password fail, per account from
//! one client address, per account, and per client address; a model provider be checked, per
//! account and per workspace. Held in memory: a restart forgets it, and each `fournil ui`
//! process counts alone.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};

use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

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
/// Past this many keys, those with nothing left in the window are dropped.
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

/// When each key last acted, within a sliding window of `length`.
#[derive(Debug)]
pub struct Window<K> {
    length: SignedDuration,
    times: Mutex<HashMap<K, VecDeque<Timestamp>>>,
}

impl<K: Eq + Hash + Clone> Window<K> {
    #[must_use]
    pub fn new(length: SignedDuration) -> Self {
        Self {
            length,
            times: Mutex::default(),
        }
    }

    /// Counts one more for every key, or, when one of them already holds its limit within the
    /// window, counts nothing and says how long until it has room.
    ///
    /// # Errors
    ///
    /// The longest wait among the keys at their limit.
    pub fn count(&self, keys: &[(K, usize)], now: Timestamp) -> Result<(), SignedDuration> {
        let length = self.length;
        let mut times = self.times.lock().unwrap_or_else(PoisonError::into_inner);
        if times.len() > PRUNE_ABOVE {
            times.retain(|_, times| times.back().is_some_and(|at| *at + length > now));
        }
        let wait = keys
            .iter()
            .filter_map(|(key, limit)| {
                let times = times.get_mut(key)?;
                times.retain(|at| *at + length > now);
                (times.len() >= *limit).then(|| times[times.len() - limit] + length - now)
            })
            .max();
        if let Some(wait) = wait {
            return Err(wait);
        }
        for (key, _) in keys {
            times.entry(key.clone()).or_default().push_back(now);
        }
        Ok(())
    }
}

/// A login let through, counted as a failure until [`Limiter::succeed`] says otherwise: so
/// that logins checked at once cannot all go past the limit.
#[derive(Debug)]
pub struct Attempt {
    keys: Vec<(Key, usize)>,
    at: Timestamp,
}

#[derive(Debug)]
pub struct Limiter {
    failures: Window<Key>,
}

impl Default for Limiter {
    fn default() -> Self {
        Self {
            failures: Window::new(WINDOW),
        }
    }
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
        self.failures.count(&keys, now)?;
        Ok(Attempt { keys, at: now })
    }

    /// Takes back a login proved right: from where it came, the account's failures go.
    pub fn succeed(&self, attempt: Attempt) {
        let mut failures = self
            .failures
            .times
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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

/// The checks of model providers one account asks for within [`CHECK_WINDOW`], in any
/// workspace, before its next one waits.
pub const CHECKS_PER_ACCOUNT: usize = 10;
/// The checks of model providers one workspace's admins ask for within [`CHECK_WINDOW`],
/// together, before the next one waits.
pub const CHECKS_PER_WORKSPACE: usize = 20;
pub const CHECK_WINDOW: SignedDuration = SignedDuration::from_mins(10);
/// The GitHub App manifests the whole instance turns into apps within [`CHECK_WINDOW`]: GitHub
/// counts each against the 60 calls an hour it allows the server's address unauthenticated,
/// which one workspace must not spend for all.
pub const CONVERSIONS_PER_INSTANCE: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Checker {
    Account(Uuid),
    Workspace(Uuid),
    Conversions,
}

/// How often model providers are checked, each check a call from the server's address with a
/// key someone typed: so that the instance is no oracle for trying keys in bulk.
#[derive(Debug)]
pub struct ProviderChecks(Window<Checker>);

impl Default for ProviderChecks {
    fn default() -> Self {
        Self(Window::new(CHECK_WINDOW))
    }
}

impl ProviderChecks {
    /// Lets `account` check a provider of `workspace`, counting it, or says how long it must
    /// wait.
    ///
    /// # Errors
    ///
    /// The wait, when the account or the workspace holds its limit within [`CHECK_WINDOW`].
    pub fn check(
        &self,
        account: Uuid,
        workspace: Uuid,
        now: Timestamp,
    ) -> Result<(), SignedDuration> {
        self.0.count(
            &[
                (Checker::Account(account), CHECKS_PER_ACCOUNT),
                (Checker::Workspace(workspace), CHECKS_PER_WORKSPACE),
            ],
            now,
        )
    }

    /// Lets `account` turn a GitHub App manifest into an app for `workspace`, counting it as a
    /// check and against the instance's conversions, or says how long it must wait.
    ///
    /// # Errors
    ///
    /// The wait, when the account, the workspace or the instance holds its limit.
    pub fn convert(
        &self,
        account: Uuid,
        workspace: Uuid,
        now: Timestamp,
    ) -> Result<(), SignedDuration> {
        self.0.count(
            &[
                (Checker::Account(account), CHECKS_PER_ACCOUNT),
                (Checker::Workspace(workspace), CHECKS_PER_WORKSPACE),
                (Checker::Conversions, CONVERSIONS_PER_INSTANCE),
            ],
            now,
        )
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

    fn checked(checks: &ProviderChecks, account: Uuid, workspace: Uuid, times: usize) {
        for _ in 0..times {
            checks.check(account, workspace, now()).unwrap();
        }
    }

    #[test]
    fn makes_every_workspace_wait_after_five_conversions_on_the_instance() {
        let checks = ProviderChecks::default();
        for _ in 0..CONVERSIONS_PER_INSTANCE {
            checks
                .convert(Uuid::now_v7(), Uuid::now_v7(), now())
                .unwrap();
        }

        let waited = checks.convert(Uuid::now_v7(), Uuid::now_v7(), now());

        assert!(waited.is_err());
    }

    #[test]
    fn makes_an_account_wait_after_ten_checks_across_workspaces() {
        let checks = ProviderChecks::default();
        let account = Uuid::now_v7();
        checked(&checks, account, Uuid::now_v7(), CHECKS_PER_ACCOUNT / 2);
        checked(&checks, account, Uuid::now_v7(), CHECKS_PER_ACCOUNT / 2);

        let waited = checks.check(account, Uuid::now_v7(), now());

        assert_eq!(waited, Err(CHECK_WINDOW));
    }

    #[test]
    fn makes_a_workspace_wait_after_twenty_checks_across_accounts() {
        let checks = ProviderChecks::default();
        let workspace = Uuid::now_v7();
        checked(&checks, Uuid::now_v7(), workspace, CHECKS_PER_ACCOUNT);
        checked(
            &checks,
            Uuid::now_v7(),
            workspace,
            CHECKS_PER_WORKSPACE - CHECKS_PER_ACCOUNT,
        );

        let waited = checks.check(Uuid::now_v7(), workspace, now());

        assert_eq!(waited, Err(CHECK_WINDOW));
    }

    #[test]
    fn lets_an_account_check_again_once_its_checks_leave_the_window() {
        let checks = ProviderChecks::default();
        let (account, workspace) = (Uuid::now_v7(), Uuid::now_v7());
        checked(&checks, account, workspace, CHECKS_PER_ACCOUNT);

        let next = checks.check(account, workspace, now() + CHECK_WINDOW);

        assert_eq!(next, Ok(()));
    }
}
