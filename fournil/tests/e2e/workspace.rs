//! The workspace a scenario runs in: it holds the sandbox repository, reaches Anthropic with
//! the test's credential, and runs every role on `FOURNIL_E2E_MODEL`, each ticket
//! capped at `FOURNIL_E2E_TICKET_BUDGET`.

use std::collections::BTreeMap;

use domain::config::default_sensitive_paths;
use domain::config::{Component, OperatorConfig};
use domain::connection::{CredentialFacts, ReachableRepository};
use domain::repository::{RepositorySettings, Usage};
use domain::run::Usd;
use domain::secret::Secret;
use store_postgres::Database;
use store_postgres::budgets::BudgetSettings;
use store_postgres::connections::NewConnection;
use store_postgres::credentials::{OpeningKey, SealingKey};
use store_postgres::profiles::{ModelChoice, ModelRole, ProfileSettings};
use store_postgres::providers::{NewProvider, ProviderKind};

use uuid::Uuid;

use crate::sandbox::{Reach, setting_or};

/// Never checked: nobody signs in during a scenario.
const UNUSABLE_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

/// What a test sets in the settings of the repository under test.
#[derive(Debug, Clone, Copy)]
pub struct Repository {
    pub auto_merge: bool,
}

/// Writes a fresh key pair to `config`'s key files, migrates the database, then creates the workspace `e2e-<suffix>`,
/// taking the sandbox repository from whichever workspace an earlier scenario left it in.
pub async fn seed(config: &OperatorConfig, reach: &Reach, repository: Repository, suffix: &str) {
    let providers = &config.model_providers;
    let key = OpeningKey::generate();
    key.write(
        providers.private_key_file.as_ref().unwrap(),
        providers.public_key_file.as_ref().unwrap(),
    )
    .unwrap();
    store_postgres::migrate(&config.database).await.unwrap();
    let database = Database::connect(&config.database, Component::Ui)
        .await
        .unwrap();
    let now = jiff::Timestamp::now();
    let owner = database
        .accounts()
        .make_super_admin("e2e@fournil.example", UNUSABLE_HASH, false)
        .await
        .unwrap()
        .user
        .id;
    let workspaces = database.workspaces();
    let repositories = database.repositories();
    for held in repositories.holdings().await.unwrap() {
        if held.repo == reach.repo {
            repositories
                .detach(held.workspace_id, &held.repo, now)
                .await
                .unwrap();
        }
    }
    let workspace = workspaces
        .create(
            &format!("e2e-{suffix}"),
            "End to end",
            owner,
            &default_sensitive_paths(),
        )
        .await
        .unwrap()
        .id;
    attach(&database, key.sealing_key(), workspace, owner, reach).await;
    let settings = RepositorySettings {
        auto_merge: repository.auto_merge,
        ..RepositorySettings::default()
    };
    repositories
        .update_settings(workspace, &reach.repo, &settings)
        .await
        .unwrap();
    let (kind, credential) = credential();
    let provider = database
        .providers()
        .create(
            key.sealing_key(),
            workspace,
            NewProvider {
                name: "Anthropic",
                kind,
                base_url: None,
                credential: Some(&credential),
                models: &[],
                created_by: owner,
            },
        )
        .await
        .unwrap()
        .id;
    let budget = BudgetSettings {
        name: "e2e",
        per_ticket: Some(per_ticket()),
        daily: Some(Usd(5.0)),
    };
    let budget = database
        .budgets()
        .create(workspace, budget)
        .await
        .unwrap()
        .budget
        .id;
    database
        .profiles()
        .set_defaults(workspace, &defaults(provider, budget))
        .await
        .unwrap();
}

/// Attaches the sandbox repository through a connection of the workspace's own, listed here
/// rather than by fournil so that the scenario starts at once.
async fn attach(
    database: &Database,
    key: &SealingKey,
    workspace: Uuid,
    owner: Uuid,
    reach: &Reach,
) {
    let now = jiff::Timestamp::now();
    let connections = database.connections();
    let connection = connections
        .create(
            key,
            workspace,
            NewConnection {
                name: "Sandbox",
                kind: reach.kind,
                url: &reach.url,
                app: reach.app,
                credential: &reach.credential,
                facts: &CredentialFacts {
                    account: "fournil".to_owned(),
                    scopes: Vec::new(),
                    expires_at: None,
                },
                checked_at: now,
                unusable_reason: None,
                created_by: owner,
            },
        )
        .await
        .unwrap()
        .id;
    let hour = jiff::SignedDuration::from_hours(1);
    let due = connections.list_due(now + hour, i64::MAX).await.unwrap();
    let due = due.iter().find(|due| due.id == connection).unwrap();
    let listed = ReachableRepository {
        path: reach.repo.path.clone(),
        administered: true,
    };
    let repositories = database.repositories();
    repositories
        .record_listing(due, &[listed], now, now + hour)
        .await
        .unwrap();
    repositories
        .attach(
            workspace,
            connection,
            Usage::Managed,
            std::slice::from_ref(&reach.repo.path),
            now,
        )
        .await
        .unwrap();
}

/// The test's Anthropic API key, else its Claude subscription token.
fn credential() -> (ProviderKind, Secret) {
    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY") {
        return (ProviderKind::AnthropicApiKey, Secret::new(key));
    }
    let token = std::env::var("ANTHROPIC_OAUTH_TOKEN").unwrap_or_else(|_| {
        panic!("neither ANTHROPIC_API_KEY nor ANTHROPIC_OAUTH_TOKEN is set: run `task test:e2e`")
    });
    (ProviderKind::ClaudeSubscription, Secret::new(token))
}

fn per_ticket() -> Usd {
    let budget = setting_or("FOURNIL_E2E_TICKET_BUDGET", "1.0");
    let amount = budget
        .parse()
        .unwrap_or_else(|_| panic!("FOURNIL_E2E_TICKET_BUDGET is not a number: {budget}"));
    Usd(amount)
}

fn defaults(provider: Uuid, budget: Uuid) -> ProfileSettings {
    let model = setting_or("FOURNIL_E2E_MODEL", "claude-haiku-5-5");
    let model = model
        .strip_prefix("anthropic/")
        .unwrap_or(&model)
        .to_owned();
    ProfileSettings {
        attempts: 2.try_into().unwrap(),
        budget_id: Some(budget),
        models: ModelRole::ALL
            .into_iter()
            .map(|role| {
                let choice = ModelChoice {
                    provider_id: provider,
                    model: model.clone(),
                };
                (role, choice)
            })
            .collect::<BTreeMap<_, _>>(),
    }
}
