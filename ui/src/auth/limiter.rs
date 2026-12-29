//! How often something may happen over a sliding window: a password fail, per account from
//! one client address, per account, and per client address; a credential be checked, per
//! account and per workspace. Counted in the database, by all the replicas of the UI together.

use std::net::IpAddr;
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use store_postgres::accounts::{Digest, StoreResult};
use store_postgres::limits::{Count, CountError, Limits};
use uuid::Uuid;

/// The failures an account takes from one client address within [`WINDOW`] before its logins
/// from there wait.
pub const PER_ACCOUNT_AND_ADDRESS: u32 = 5;
/// The failures an account takes within [`WINDOW`], whatever the addresses, before every login
/// of it waits: high enough that one address alone cannot lock a person out.
pub const PER_ACCOUNT: u32 = 50;
/// The failures one client address makes within [`WINDOW`], whatever the accounts, before its
/// logins wait.
pub const PER_ADDRESS: u32 = 20;
pub const WINDOW: Duration = Duration::from_mins(15);

/// What names a count in the database: `kind`, which holds no NUL and keeps the counts apart,
/// then `parts`, of which the last alone may hold one.
fn digest(kind: &str, parts: &[&[u8]]) -> Digest {
    let mut hasher = Sha256::new_with_prefix(kind);
    for part in parts {
        hasher.update([0]);
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// An IPv4 address, also one written as IPv6 as a dual-stack listener does, or the /64 of an
/// IPv6 one, which one host usually holds whole.
fn address(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        v4 @ IpAddr::V4(_) => v4,
        IpAddr::V6(v6) => {
            let mut segments = v6.segments();
            segments[4..].fill(0);
            IpAddr::from(segments)
        }
    }
}

/// A login let through, counted as a failure until [`Limiter::succeed`] says otherwise: so
/// that logins checked at once cannot all go past the limit.
#[derive(Debug)]
pub struct Attempt {
    id: Uuid,
    /// The count of the account from the login's address.
    from_there: Option<Digest>,
}

#[derive(Debug)]
pub struct Limiter(Limits);

impl Limiter {
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self(limits)
    }

    /// Lets a login for `email` from `ip` go ahead, or says how long it must wait. An email of
    /// no account counts alike, so that the limit tells nothing about which exist.
    ///
    /// # Errors
    ///
    /// The wait, when one of the login's counts is full within [`WINDOW`], or the database's.
    pub async fn attempt(&self, email: &str, ip: Option<IpAddr>) -> Result<Attempt, CountError> {
        // As the database compares emails, ASCII letters only, so that no spelling of one
        // account escapes its count.
        let email = email.to_ascii_lowercase();
        let ip = ip.map(|ip| address(ip).to_string());
        let mut counts = vec![Count {
            key: digest("login account", &[email.as_bytes()]),
            most: PER_ACCOUNT,
        }];
        let from_there = ip.as_ref().map(|ip| {
            digest(
                "login account and address",
                &[ip.as_bytes(), email.as_bytes()],
            )
        });
        if let Some((ip, key)) = ip.zip(from_there) {
            counts.push(Count {
                key,
                most: PER_ACCOUNT_AND_ADDRESS,
            });
            counts.push(Count {
                key: digest("login address", &[ip.as_bytes()]),
                most: PER_ADDRESS,
            });
        }
        let id = self.0.count(counts, WINDOW).await?;
        Ok(Attempt { id, from_there })
    }

    /// Takes back a login proved right: from where it came, the account's failures go.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn succeed(&self, attempt: Attempt) -> StoreResult<()> {
        self.0
            .take_back(attempt.id, attempt.from_there.as_ref())
            .await
    }
}

/// The checks of credentials one account asks for within [`CHECK_WINDOW`], in any workspace,
/// before its next one waits.
pub const CHECKS_PER_ACCOUNT: u32 = 10;
/// The checks of credentials one workspace's admins ask for within [`CHECK_WINDOW`], together,
/// before the next one waits.
pub const CHECKS_PER_WORKSPACE: u32 = 20;
pub const CHECK_WINDOW: Duration = Duration::from_mins(10);
/// The GitHub App manifests the whole instance turns into apps within [`CHECK_WINDOW`]: GitHub
/// counts each against the 60 calls an hour it allows the server's address unauthenticated,
/// which one workspace must not spend for all.
pub const CONVERSIONS_PER_INSTANCE: u32 = 5;

/// How often credentials are checked, each check a call from the server's address with a
/// key someone typed: so that the instance is no oracle for trying keys in bulk.
#[derive(Debug)]
pub struct ProviderChecks(Limits);

fn checks(account: Uuid, workspace: Uuid) -> [Count; 2] {
    [
        Count {
            key: digest("checks account", &[account.as_bytes()]),
            most: CHECKS_PER_ACCOUNT,
        },
        Count {
            key: digest("checks workspace", &[workspace.as_bytes()]),
            most: CHECKS_PER_WORKSPACE,
        },
    ]
}

impl ProviderChecks {
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self(limits)
    }

    /// Lets `account` check a credential of `workspace`, counting it, or says how long it must
    /// wait.
    ///
    /// # Errors
    ///
    /// The wait, when the account or the workspace holds its limit within [`CHECK_WINDOW`], or
    /// the database's.
    pub async fn check(&self, account: Uuid, workspace: Uuid) -> Result<(), CountError> {
        self.0
            .count(checks(account, workspace).into(), CHECK_WINDOW)
            .await
            .map(drop)
    }

    /// Lets `account` turn a GitHub App manifest into an app for `workspace`, counting it as a
    /// check and against the instance's conversions, or says how long it must wait.
    ///
    /// # Errors
    ///
    /// The wait, when the account, the workspace or the instance holds its limit, or the
    /// database's.
    pub async fn convert(&self, account: Uuid, workspace: Uuid) -> Result<(), CountError> {
        let [account, workspace] = checks(account, workspace);
        let instance = Count {
            key: digest("conversions", &[]),
            most: CONVERSIONS_PER_INSTANCE,
        };
        self.0
            .count(vec![account, workspace, instance], CHECK_WINDOW)
            .await
            .map(drop)
    }
}

/// The tickets one account opens within [`CREATION_WINDOW`], in any workspace, before its next one
/// waits.
pub const TICKETS_PER_ACCOUNT: u32 = 30;
/// The tickets one workspace opens within [`CREATION_WINDOW`], whoever asks, before the next one
/// waits: the calls go against the quota its connection does everything else with.
pub const TICKETS_PER_WORKSPACE: u32 = 60;
pub const CREATION_WINDOW: Duration = Duration::from_mins(10);

/// Why an account may not open a ticket now.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct CreationError(#[from] pub CountError);

/// How often tickets are opened: an agent that loops floods no repository.
#[derive(Debug)]
pub struct TicketCreations(Limits);

impl TicketCreations {
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self(limits)
    }

    /// Lets `account` open a ticket in `workspace`, counting it, or says how long it must wait.
    ///
    /// # Errors
    ///
    /// The wait, when the account or the workspace holds its limit within [`CREATION_WINDOW`], or
    /// the database's.
    pub async fn create(&self, account: Uuid, workspace: Uuid) -> Result<(), CreationError> {
        let counts = vec![
            Count {
                key: digest("tickets account", &[account.as_bytes()]),
                most: TICKETS_PER_ACCOUNT,
            },
            Count {
                key: digest("tickets workspace", &[workspace.as_bytes()]),
                most: TICKETS_PER_WORKSPACE,
            },
        ];
        self.0.count(counts, CREATION_WINDOW).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use domain::config::Component;
    use sqlx::PgPool;
    use store_postgres::testing::as_component;

    use super::*;

    const ADA: &str = "ada@acme.example";

    async fn limits(pool: &PgPool) -> Limits {
        Limits::new(as_component(pool, Component::Ui).await)
    }

    async fn limiter(pool: &PgPool) -> Limiter {
        Limiter::new(limits(pool).await)
    }

    async fn checks(pool: &PgPool) -> ProviderChecks {
        ProviderChecks::new(limits(pool).await)
    }

    fn ip(value: &str) -> IpAddr {
        value.parse().unwrap()
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn makes_an_account_wait_after_its_tickets_in_any_workspace(pool: PgPool) {
        let creations = TicketCreations::new(limits(&pool).await);
        let ada = Uuid::from_u128(1);
        for n in 0..TICKETS_PER_ACCOUNT {
            let workspace = Uuid::from_u128(u128::from(n) + 10);
            creations.create(ada, workspace).await.unwrap();
        }

        let waited = creations.create(ada, Uuid::from_u128(2)).await;

        assert!(
            matches!(waited, Err(CreationError(CountError::Full(_)))),
            "{waited:?}"
        );
    }

    async fn failed(limiter: &Limiter, email: &str, address: &str, times: u32) {
        for _ in 0..times {
            limiter.attempt(email, Some(ip(address))).await.unwrap();
        }
    }

    fn assert_full<T: std::fmt::Debug>(outcome: &Result<T, CountError>) {
        assert!(matches!(outcome, Err(CountError::Full(_))), "{outcome:?}");
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn makes_an_account_wait_after_five_failures_from_one_address(pool: PgPool) {
        let limiter = limiter(&pool).await;
        failed(&limiter, ADA, "192.0.2.1", PER_ACCOUNT_AND_ADDRESS).await;

        let waited = limiter.attempt(ADA, Some(ip("192.0.2.1"))).await;

        assert_full(&waited);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn lets_the_account_in_from_another_address_meanwhile(pool: PgPool) {
        let limiter = limiter(&pool).await;
        failed(&limiter, ADA, "192.0.2.1", PER_ACCOUNT_AND_ADDRESS).await;

        let other = limiter.attempt(ADA, Some(ip("198.51.100.7"))).await;

        assert!(other.is_ok(), "{other:?}");
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn makes_an_account_wait_after_failures_from_many_addresses(pool: PgPool) {
        let limiter = limiter(&pool).await;
        for i in 0..PER_ACCOUNT {
            failed(&limiter, ADA, &format!("192.0.2.{i}"), 1).await;
        }

        let waited = limiter.attempt(ADA, Some(ip("198.51.100.7"))).await;

        assert_full(&waited);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn counts_every_ascii_case_of_an_email_as_one_account(pool: PgPool) {
        let limiter = limiter(&pool).await;
        failed(&limiter, ADA, "192.0.2.1", PER_ACCOUNT_AND_ADDRESS - 1).await;
        failed(&limiter, "Ada@acme.example", "192.0.2.1", 1).await;

        let waited = limiter
            .attempt("ADA@ACME.EXAMPLE", Some(ip("192.0.2.1")))
            .await;

        assert_full(&waited);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn makes_an_address_wait_after_failures_across_accounts(pool: PgPool) {
        let limiter = limiter(&pool).await;
        for i in 0..PER_ADDRESS {
            failed(&limiter, &format!("user{i}@acme.example"), "192.0.2.1", 1).await;
        }

        let waited = limiter
            .attempt("new@acme.example", Some(ip("192.0.2.1")))
            .await;

        assert_full(&waited);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn counts_an_ipv6_slash_64_as_one_address(pool: PgPool) {
        let limiter = limiter(&pool).await;
        for i in 0..PER_ADDRESS {
            let email = format!("user{i}@acme.example");
            failed(&limiter, &email, &format!("2001:db8::{i:x}"), 1).await;
        }

        let waited = limiter
            .attempt("new@acme.example", Some(ip("2001:db8::ffff:1")))
            .await;

        assert_full(&waited);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn counts_an_ipv4_address_written_as_ipv6_as_itself(pool: PgPool) {
        let limiter = limiter(&pool).await;
        for i in 0..PER_ADDRESS {
            let email = format!("user{i}@acme.example");
            failed(&limiter, &email, "::ffff:192.0.2.1", 1).await;
        }

        let same = limiter
            .attempt("new@acme.example", Some(ip("192.0.2.1")))
            .await;
        let other = limiter
            .attempt("new@acme.example", Some(ip("::ffff:198.51.100.7")))
            .await;

        assert_full(&same);
        assert!(other.is_ok(), "{other:?}");
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn a_proved_password_clears_the_account_from_its_address(pool: PgPool) {
        let limiter = limiter(&pool).await;
        failed(&limiter, ADA, "192.0.2.1", PER_ACCOUNT_AND_ADDRESS - 1).await;
        let right = limiter.attempt(ADA, Some(ip("192.0.2.1"))).await.unwrap();

        limiter.succeed(right).await.unwrap();

        failed(&limiter, ADA, "192.0.2.1", PER_ACCOUNT_AND_ADDRESS).await;
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn a_proved_password_leaves_the_failures_of_its_address_on_other_accounts(pool: PgPool) {
        let limiter = limiter(&pool).await;
        for i in 0..PER_ADDRESS - 1 {
            failed(&limiter, &format!("user{i}@acme.example"), "192.0.2.1", 1).await;
        }
        let right = limiter.attempt(ADA, Some(ip("192.0.2.1"))).await.unwrap();

        limiter.succeed(right).await.unwrap();

        failed(&limiter, "last@acme.example", "192.0.2.1", 1).await;
        let waited = limiter
            .attempt("new@acme.example", Some(ip("192.0.2.1")))
            .await;
        assert_full(&waited);
    }

    async fn checked(checks: &ProviderChecks, account: Uuid, workspace: Uuid, times: u32) {
        for _ in 0..times {
            checks.check(account, workspace).await.unwrap();
        }
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn makes_every_workspace_wait_after_five_conversions_on_the_instance(pool: PgPool) {
        let checks = checks(&pool).await;
        for _ in 0..CONVERSIONS_PER_INSTANCE {
            checks
                .convert(Uuid::now_v7(), Uuid::now_v7())
                .await
                .unwrap();
        }

        let waited = checks.convert(Uuid::now_v7(), Uuid::now_v7()).await;

        assert_full(&waited);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn makes_an_account_wait_after_ten_checks_across_workspaces(pool: PgPool) {
        let checks = checks(&pool).await;
        let account = Uuid::now_v7();
        checked(&checks, account, Uuid::now_v7(), CHECKS_PER_ACCOUNT / 2).await;
        checked(&checks, account, Uuid::now_v7(), CHECKS_PER_ACCOUNT / 2).await;

        let waited = checks.check(account, Uuid::now_v7()).await;

        assert_full(&waited);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn makes_a_workspace_wait_after_twenty_checks_across_accounts(pool: PgPool) {
        let checks = checks(&pool).await;
        let workspace = Uuid::now_v7();
        for _ in 0..CHECKS_PER_WORKSPACE / CHECKS_PER_ACCOUNT {
            checked(&checks, Uuid::now_v7(), workspace, CHECKS_PER_ACCOUNT).await;
        }

        let waited = checks.check(Uuid::now_v7(), workspace).await;

        assert_full(&waited);
    }
}
