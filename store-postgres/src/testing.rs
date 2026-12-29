//! What other crates' tests reach the database with: a pool that acts as one component's
//! role, granted exactly what `fournil migrate` grants it, so that a query outside its grants
//! fails there as it would in production; and roles of their own for the tests that create
//! roles.

#![allow(
    clippy::missing_panics_doc,
    reason = "test helpers, which fail the test when the database refuses them"
)]

use std::collections::BTreeMap;
use std::time::Duration;

use domain::config::{Component, DatabaseConfig, RoleConfig};
use domain::event::RunStarted;
use domain::observation::{Snapshot, TicketRecord};
use domain::outcome::Role;
use domain::ports::gateway::GatewayAccess;
use domain::repo::RepoRef;
use domain::repository::Usage;
use domain::run::{
    Charge, CommitId, GitRemote, LeasedModel, MirrorSpec, Model, ModelApi, Prices, RunId, RunInput,
    RunSpec, TargetSpec, TicketText, Usd, WorkspaceSpec,
};
use domain::secret::Secret;
use domain::ticket::{IssueNumber, TicketId};
use domain::tools::Tooling;
use jiff::Timestamp;
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::observations::Observations;
use crate::pullers::Share;
use crate::repositories::Repositories;
use crate::roles;
use crate::snapshots::Snapshots;

/// A pool on `pool`'s database whose sessions act as `fournil_test_<component>`, granted that
/// component's tables.
pub async fn as_component(pool: &PgPool, component: Component) -> PgPool {
    let role = format!("fournil_test_{component}");
    // Roles span the server, which the tests' databases share: several tests create this one
    // at once, and all but one find it there.
    sqlx::raw_sql(AssertSqlSafe(format!(
        "DO $$ BEGIN CREATE ROLE {role} NOLOGIN; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$"
    )))
    .execute(pool)
    .await
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    roles::grant_tables(&mut conn, component, &role)
        .await
        .unwrap();
    let options = (*pool.connect_options())
        .clone()
        .options([("role", role.as_str())]);
    PgPoolOptions::new().connect_with(options).await.unwrap()
}

/// A connection of the workspace to `repo`'s forge, which reaches `repo` and administers it: the
/// workspace's own when it has one already. Its credential opens with no key, and its list never
/// grows old.
pub async fn connection_to(pool: &PgPool, workspace: Uuid, repo: &RepoRef) -> Uuid {
    let connection: Uuid = sqlx::query_scalar(
        "INSERT INTO forge_connections (id, workspace_id, display_name, connection_kind, web_url, \
         recipient, encapsulated_key, ciphertext, account_name, checked_at, listed_at) \
         VALUES ($1, $2, $3, 'gitlab_token', $3, '', '', '', 'bot', now(), '2100-01-01Z') \
         ON CONFLICT (workspace_id, display_name) DO UPDATE SET checked_at = now() RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(workspace)
    .bind(repo.forge.web_url())
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO connection_repositories (connection_id, repository_path, administered) \
         VALUES ($1, $2, true) ON CONFLICT DO NOTHING",
    )
    .bind(connection)
    .bind(&repo.path)
    .execute(pool)
    .await
    .unwrap();
    connection
}

/// Attaches `repo` to the workspace from `now`, through [`connection_to`].
pub async fn attach(pool: &PgPool, workspace: Uuid, repo: &RepoRef, usage: Usage, now: Timestamp) {
    let connection = connection_to(pool, workspace, repo).await;
    Repositories::new(pool.clone())
        .attach(
            workspace,
            connection,
            usage,
            std::slice::from_ref(&repo.path),
            now,
        )
        .await
        .unwrap();
}

/// A pool on no server, for a test that never reaches the database: a query fails at once.
#[must_use]
pub fn unreachable() -> PgPool {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://fournil@127.0.0.1:1/fournil")
        .unwrap()
}

/// Roles of names no other test uses, since roles span the server the tests share, dropped
/// with [`Roles::remove`].
pub struct Roles {
    users: BTreeMap<Component, String>,
}

impl Default for Roles {
    fn default() -> Self {
        Self::new()
    }
}

impl Roles {
    #[must_use]
    pub fn new() -> Self {
        let suffix = uuid::Uuid::now_v7().simple().to_string();
        let users = Component::ALL
            .into_iter()
            .map(|component| (component, format!("fournil_{}_{component}", &suffix[20..])))
            .collect();
        Self { users }
    }

    #[must_use]
    pub fn user(&self, component: Component) -> &str {
        &self.users[&component]
    }

    /// The configuration of `pool`'s database, with these roles and no passwords.
    #[must_use]
    pub fn config(&self, pool: &PgPool) -> DatabaseConfig {
        let options = pool.connect_options();
        DatabaseConfig {
            url: format!(
                "postgres://{}@{}:{}/{}",
                options.get_username(),
                options.get_host(),
                options.get_port(),
                options.get_database().unwrap()
            ),
            password_file: None,
            roles: self
                .users
                .iter()
                .map(|(component, user)| {
                    let role = RoleConfig {
                        user: Some(user.clone()),
                        password_file: None,
                    };
                    (*component, role)
                })
                .collect(),
        }
    }

    pub async fn remove(self, pool: &PgPool) {
        for user in self.users.values() {
            drop_role(pool, user).await;
        }
    }
}

pub async fn drop_role(pool: &PgPool, user: &str) {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)")
            .bind(user)
            .fetch_one(pool)
            .await
            .unwrap();
    if exists {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP OWNED BY {user}; DROP ROLE {user}"
        )))
        .execute(pool)
        .await
        .unwrap();
    }
}

/// An author run of `acme/shop#<issue>` that reads another repository, each of its three
/// credentials a value of its own.
#[must_use]
pub fn run_spec(run: &str, issue: u64) -> RunSpec {
    let remote = |name: &str, token: &str| GitRemote {
        url: format!("https://github.com/acme/{name}.git"),
        username: "x-access-token".into(),
        token: Secret::new(token),
    };
    let shop = RepoRef::new("github.com", "acme/shop");
    RunSpec {
        run: RunId(run.into()),
        ticket: TicketId {
            repo: shop.clone(),
            issue: IssueNumber(issue),
        },
        role: Role::Author,
        model: LeasedModel {
            id: Model("claude-opus-5-5".into()),
            api: ModelApi::Anthropic,
            prices: Some(Prices::flat(5.0, 25.0)),
            gateway: GatewayAccess {
                base_url: "http://127.0.0.1:4100/models/anthropic".into(),
                token: Secret::new("gateway-token"),
            },
        },
        budget: Some(Usd(5.0)),
        charge: Charge {
            workspace: Uuid::from_u128(1),
            profile: None,
            budget: None,
        },
        resume: None,
        workspace: WorkspaceSpec {
            target: TargetSpec {
                repo: shop,
                remote: remote("shop", "shop-token"),
                base: CommitId("0123abc".into()),
                checkout: "0123abc".into(),
            },
            mirrors: vec![MirrorSpec {
                repo: RepoRef::new("github.com", "acme/billing"),
                remote: remote("billing", "billing-token"),
                head: CommitId("4567def".into()),
                default_branch: "main".into(),
                description: None,
            }],
        },
        input: RunInput::Ticket(TicketText {
            title: "Add a file".into(),
            body: "Add f.txt.".into(),
        }),
        broker_projects: vec![],
        broker: None,
        tooling: Tooling::Default,
    }
}

/// What the event log is to hold once the run of `spec` has started.
#[must_use]
pub fn announcement(spec: &RunSpec) -> RunStarted {
    RunStarted {
        ticket: (&spec.ticket).into(),
        workspace_id: Some(spec.charge.workspace),
        run_id: spec.run.0.clone(),
        role: "author".into(),
        model: spec.model.id.0.clone(),
        base: spec.workspace.target.base.0.clone(),
        resumed_session: None,
        profile: None,
        budget_id: None,
        title: Some("Add a file".into()),
    }
}

/// Has a runner follow `run`, silent for `silence`, whether the run was asked for or not.
pub async fn follow(pool: &PgPool, run: &str, silence: Duration) {
    sqlx::query(
        "INSERT INTO runs (run_id, workspace_id, quota_holder, forge, repository_path, issue, recipient, \
         announcement, cause, claimed_at, runner_id, renewed_at) \
         VALUES ($1, gen_random_uuid(), gen_random_uuid(), 'github.com', $1, 1, '', '{}', '{}', now(), \
         gen_random_uuid(), clock_timestamp() - make_interval(secs => $2)) \
         ON CONFLICT (run_id) DO UPDATE SET renewed_at = excluded.renewed_at",
    )
    .bind(run)
    .bind(silence.as_secs_f64())
    .execute(pool)
    .await
    .unwrap();
}

/// Keeps `pass` as a puller of its own would, alone with every workspace, then leaves.
pub async fn keep_pass(pool: &PgPool, snapshots: &Snapshots, pass: &Snapshot) {
    let share = Share::new(pool.clone());
    share.take().await.unwrap();
    let kept = snapshots.keep(&share, pass).await.unwrap();
    share.leave().await.unwrap();
    assert!(kept, "the puller was taken for dead");
}

/// Keeps `records` as a puller of its own would, alone with every workspace, then leaves.
pub async fn record_pass(
    pool: &PgPool,
    observations: &Observations,
    at: Timestamp,
    records: &[TicketRecord],
    gone: &[TicketId],
) {
    let share = Share::new(pool.clone());
    share.take().await.unwrap();
    let kept = observations.record(&share, at, records, gone).await;
    share.leave().await.unwrap();
    assert!(kept.unwrap(), "the puller was taken for dead");
}
