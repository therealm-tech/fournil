//! The workspace a scenario runs in: it holds the sandbox repository, reaches Anthropic with
//! the test's credential, and runs every role on `FOURNIL_E2E_MODEL`, each ticket and release
//! capped at `FOURNIL_E2E_TICKET_BUDGET`.

use std::collections::BTreeMap;

use domain::budget::{Amount, Unit};
use domain::config::OperatorConfig;
use domain::run::Usd;
use domain::secret::Secret;
use store_postgres::Database;
use store_postgres::credentials::CredentialKey;
use store_postgres::profiles::{Budget, ModelChoice, ModelRole, ProfileSettings};
use store_postgres::providers::{NewProvider, ProviderKind};

use crate::sandbox::{ForgeSection, setting_or};

/// Never checked: nobody signs in during a scenario.
const UNUSABLE_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

/// Writes a fresh key to `config`'s key file, then creates the workspace `e2e-<suffix>`,
/// taking the sandbox repository from whichever workspace an earlier scenario left it in.
pub async fn seed(config: &OperatorConfig, forge: &ForgeSection, suffix: &str) {
    let key_file = config.model_providers.key_file.as_ref().unwrap();
    let master: Vec<u8> = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()]
        .iter()
        .flat_map(|id| id.into_bytes())
        .collect();
    std::fs::write(key_file, master).unwrap();
    let key = CredentialKey::read(key_file).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    let now = jiff::Timestamp::now();
    let owner = database
        .accounts()
        .make_super_admin("e2e@fournil.example", UNUSABLE_HASH, false)
        .await
        .unwrap()
        .user
        .id;
    let workspaces = database.workspaces();
    for held in workspaces.holdings().await.unwrap() {
        if held.forge == forge.id.0 && held.path == forge.path {
            workspaces
                .detach(held.workspace_id, &held.forge, &held.path, now)
                .await
                .unwrap();
        }
    }
    let workspace = workspaces
        .create(&format!("e2e-{suffix}"), "End to end", owner)
        .await
        .unwrap()
        .id;
    workspaces
        .attach(workspace, &forge.id.0, &forge.path, now)
        .await
        .unwrap();
    let (kind, credential) = credential();
    let provider = database
        .providers()
        .create(
            &key,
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
    database
        .profiles()
        .set_defaults(workspace, &defaults(provider))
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

fn defaults(provider: uuid::Uuid) -> ProfileSettings {
    let model = setting_or("FOURNIL_E2E_MODEL", "claude-haiku-5-5");
    let model = model
        .strip_prefix("anthropic/")
        .unwrap_or(&model)
        .to_owned();
    let budget = setting_or("FOURNIL_E2E_TICKET_BUDGET", "1.0");
    let budget = Amount::Usd(Usd(budget.parse().unwrap_or_else(|_| {
        panic!("FOURNIL_E2E_TICKET_BUDGET is not a number: {budget}")
    })));
    ProfileSettings {
        budget: Budget {
            unit: Unit::Usd,
            per_ticket: budget,
            attempts: 2.try_into().unwrap(),
            daily: Some(Amount::Usd(Usd(5.0))),
            per_milestone: None,
        },
        per_release: Some(budget),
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
