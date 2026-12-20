//! The workspaces as the scheduler reads them before each tick, from the database: which
//! repository each holds, its defaults and profiles, and its providers' models with their
//! credentials opened.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use domain::outcome::Role;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{Model, ModelAccess, Prices, RunModel};
use domain::workspace::{Defaults, Directory, ModelChoice, Profile, Stay, Workspace};
use engine_pi::Pi;
use scheduler::ports::Unavailable;
use store_postgres::Database;
use store_postgres::accounts::Window;
use store_postgres::credentials::CredentialKey;
use store_postgres::profiles::{ModelRole, ProfileSettings};
use store_postgres::providers::{ProviderError, ProviderKind};
use uuid::Uuid;

const EVERYTHING: Window = Window {
    limit: i64::MAX,
    offset: 0,
};

pub struct Workspaces {
    database: Database,
    /// `None` without `[model_providers] key_file`: no sealed credential opens.
    key: Option<CredentialKey>,
    /// What prices an Anthropic model: pi's catalogue.
    engine: Pi,
}

impl Workspaces {
    pub fn new(database: Database, key: Option<CredentialKey>, engine: Pi) -> Self {
        Self {
            database,
            key,
            engine,
        }
    }

    async fn workspace(&self, id: Uuid) -> PortResult<Workspace> {
        let store = self.database.profiles();
        let defaults = store.defaults(id).await.map_err(port)?;
        let profiles = store.profiles(id, EVERYTHING).await.map_err(port)?.items;
        Ok(Workspace {
            id,
            defaults: defaults.and_then(|d| defaults_of(d.settings)),
            profiles: profiles
                .into_iter()
                .filter_map(|p| Some((p.name?, profile_of(p.settings))))
                .collect(),
        })
    }
}

impl scheduler::ports::Workspaces for Workspaces {
    async fn directory(&self) -> PortResult<Directory> {
        let holdings = self.database.workspaces().holdings().await.map_err(port)?;
        let mut directory = Directory::default();
        for holding in holdings {
            let repo = RepoRef::new(&holding.forge, &holding.path);
            let stay = Stay {
                workspace: holding.workspace_id,
                since: holding.attached_at,
            };
            directory.holders.insert(repo, stay);
            if let Entry::Vacant(entry) = directory.workspaces.entry(holding.workspace_id) {
                entry.insert(self.workspace(holding.workspace_id).await?);
            }
        }
        Ok(directory)
    }

    async fn model(
        &self,
        workspace: Uuid,
        choice: &ModelChoice,
    ) -> PortResult<Result<RunModel, Unavailable>> {
        let providers = self.database.providers();
        let Some(provider) = providers
            .provider(workspace, choice.provider)
            .await
            .map_err(port)?
        else {
            return Ok(Err(Unavailable::NoProvider(choice.provider)));
        };
        let credential = if provider.has_credential {
            let Some(key) = &self.key else {
                return Ok(Err(Unavailable::NoKeyFile));
            };
            match providers.credential(key, workspace, provider.id).await {
                Ok(credential) => credential,
                Err(ProviderError::Credential(_)) => return Ok(Err(Unavailable::Unreadable)),
                Err(error) => return Err(port(error)),
            }
        } else {
            None
        };
        let id = Model(choice.model.clone());
        let model = match (provider.kind, credential) {
            (ProviderKind::AnthropicApiKey, Some(key)) => RunModel {
                priced: self.engine.priced(&id),
                access: ModelAccess::AnthropicApiKey(key),
                id,
            },
            (ProviderKind::ClaudeSubscription, Some(token)) => RunModel {
                priced: self.engine.priced(&id),
                access: ModelAccess::ClaudeSubscription(token),
                id,
            },
            (ProviderKind::AnthropicApiKey | ProviderKind::ClaudeSubscription, None) => {
                return Ok(Err(Unavailable::NoCredential));
            }
            (ProviderKind::OpenaiCompatible, key) => {
                let prices = provider
                    .models
                    .iter()
                    .find(|m| m.model == choice.model)
                    .and_then(|m| {
                        Some(Prices {
                            input: m.input_usd_per_mtok?,
                            output: m.output_usd_per_mtok?,
                        })
                    });
                RunModel {
                    priced: prices.is_some(),
                    access: ModelAccess::OpenaiCompatible {
                        base_url: provider.base_url.unwrap_or_default(),
                        key,
                        prices,
                    },
                    id,
                }
            }
        };
        Ok(Ok(model))
    }
}

fn port(error: impl std::error::Error + Send + Sync + 'static) -> PortError {
    PortError::Transient(Box::new(error))
}

fn role(role: ModelRole) -> Role {
    match role {
        ModelRole::SpecCheck => Role::SpecCheck,
        ModelRole::Author => Role::Author,
        ModelRole::Reviewer => Role::Reviewer,
        ModelRole::Releaser => Role::Releaser,
    }
}

fn models(settings: &ProfileSettings) -> BTreeMap<Role, ModelChoice> {
    settings
        .models
        .iter()
        .map(|(r, choice)| {
            (
                role(*r),
                ModelChoice {
                    provider: choice.provider_id,
                    model: choice.model.clone(),
                },
            )
        })
        .collect()
}

/// The defaults work can start under: a model for every role, and a release budget.
fn defaults_of(settings: ProfileSettings) -> Option<Defaults> {
    let models = models(&settings);
    if models.len() < Role::ALL.len() {
        return None;
    }
    Some(Defaults {
        models,
        per_release: settings.per_release?,
        budget: settings.budget,
    })
}

fn profile_of(settings: ProfileSettings) -> Profile {
    let mut models = models(&settings);
    models.remove(&Role::Releaser);
    Profile {
        models,
        budget: settings.budget,
    }
}

#[cfg(test)]
mod tests {
    use domain::budget::{Amount, Unit};
    use domain::run::Usd;
    use domain::secret::Secret;
    use scheduler::ports::Workspaces as _;
    use sqlx::PgPool;
    use store_postgres::profiles::{Budget, ModelChoice as StoredChoice};
    use store_postgres::providers::{DeclaredModel, NewProvider};

    use super::*;

    const HASH: &str =
        "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

    fn key() -> CredentialKey {
        CredentialKey::derive(&[7; 32]).unwrap()
    }

    /// A workspace holding `acme/shop`, with an OpenAI-compatible provider.
    async fn acme(pool: &PgPool) -> (Database, Uuid, Uuid, Uuid) {
        let database = Database::migrate(pool.clone()).await.unwrap();
        let owner = database
            .accounts()
            .make_super_admin("root@fournil.example", HASH, false)
            .await
            .unwrap()
            .user
            .id;
        let acme = database
            .workspaces()
            .create("acme", "Acme", owner)
            .await
            .unwrap()
            .id;
        database
            .workspaces()
            .attach(acme, "github", "acme/shop", jiff::Timestamp::now())
            .await
            .unwrap();
        let provider = database
            .providers()
            .create(
                &key(),
                acme,
                NewProvider {
                    name: "Inference",
                    kind: ProviderKind::OpenaiCompatible,
                    base_url: Some("https://llm.example.com/v1"),
                    credential: Some(&Secret::new("ep-secret")),
                    models: &[DeclaredModel {
                        model: "qwen3-coder".into(),
                        input_usd_per_mtok: Some(0.5),
                        output_usd_per_mtok: Some(2.0),
                    }],
                    created_by: owner,
                },
            )
            .await
            .unwrap()
            .id;
        (database, acme, provider, owner)
    }

    fn settings(provider: Uuid, roles: &[ModelRole]) -> ProfileSettings {
        ProfileSettings {
            budget: Budget {
                unit: Unit::Usd,
                per_ticket: Amount::Usd(Usd(10.0)),
                attempts: 3.try_into().unwrap(),
                daily: None,
                per_milestone: None,
            },
            per_release: Some(Amount::Usd(Usd(5.0))),
            models: roles
                .iter()
                .map(|r| {
                    (
                        *r,
                        StoredChoice {
                            provider_id: provider,
                            model: "qwen3-coder".into(),
                        },
                    )
                })
                .collect(),
        }
    }

    fn workspaces(database: Database, key: Option<CredentialKey>) -> Workspaces {
        Workspaces::new(database, key, Pi::new("pi"))
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn reads_which_workspace_holds_a_repository_and_its_defaults(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        database
            .profiles()
            .set_defaults(acme, &settings(provider, &ModelRole::ALL))
            .await
            .unwrap();

        let directory = workspaces(database, None).directory().await.unwrap();

        let workspace = directory
            .workspace_of(&RepoRef::new("github", "acme/shop"))
            .unwrap();
        assert_eq!(workspace.id, acme);
        assert_eq!(workspace.defaults.as_ref().unwrap().models.len(), 4);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn has_no_defaults_until_every_role_has_a_model(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        database
            .profiles()
            .set_defaults(acme, &settings(provider, &[ModelRole::Author]))
            .await
            .unwrap();

        let directory = workspaces(database, None).directory().await.unwrap();

        assert_eq!(directory.workspaces[&acme].defaults, None);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn opens_an_endpoints_key_with_its_declared_prices(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        let choice = ModelChoice {
            provider,
            model: "qwen3-coder".into(),
        };

        let model = workspaces(database, Some(key())).model(acme, &choice).await;

        assert_eq!(
            model.unwrap(),
            Ok(RunModel {
                id: Model("qwen3-coder".into()),
                access: ModelAccess::OpenaiCompatible {
                    base_url: "https://llm.example.com/v1".into(),
                    key: Some(Secret::new("ep-secret")),
                    prices: Some(Prices {
                        input: 0.5,
                        output: 2.0
                    }),
                },
                priced: true,
            })
        );
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn cannot_open_a_sealed_credential_without_the_key_file(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        let choice = ModelChoice {
            provider,
            model: "qwen3-coder".into(),
        };

        let model = workspaces(database, None).model(acme, &choice).await;

        assert_eq!(model.unwrap(), Err(Unavailable::NoKeyFile));
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn cannot_open_a_credential_sealed_under_another_key(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        let choice = ModelChoice {
            provider,
            model: "qwen3-coder".into(),
        };
        let other = CredentialKey::derive(&[9; 32]).unwrap();

        let model = workspaces(database, Some(other)).model(acme, &choice).await;

        assert_eq!(model.unwrap(), Err(Unavailable::Unreadable));
    }
}
