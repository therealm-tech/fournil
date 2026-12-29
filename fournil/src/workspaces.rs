//! The workspaces as the scheduler reads them before each tick, from the database: which
//! repositories each holds, its defaults and profiles, and its providers' models with their
//! credentials opened, once sealed again to the current public key.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use domain::budget::Budget;
use domain::outcome::Role;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::repository::Usage;
use domain::run::{MirrorSpec, Model, ModelAccess, Prices, RunModel};
use domain::workspace::{Defaults, Directory, Managed, ModelChoice, Profile, Stay, Workspace};
use engine_pi::Pi;
use scheduler::ports::Unavailable;
use store_postgres::Database;
use store_postgres::accounts::Window;
use store_postgres::credentials::Keyring;
use store_postgres::profiles::{ModelRole, ProfileSettings};
use store_postgres::providers::{ProviderError, ProviderKind};
use tracing::warn;
use uuid::Uuid;

use crate::forges::Forges;
use crate::resealing::ResealReport;

const EVERYTHING: Window = Window {
    limit: i64::MAX,
    offset: 0,
};

pub struct Workspaces {
    database: Database,
    /// Routed again with each directory, so that a tick writes with the credentials of the
    /// workspaces it read.
    forges: Forges,
    /// `None` without `[model_providers] private_key_file`: no sealed credential opens.
    keyring: Option<Keyring>,
    /// What prices an Anthropic model: pi's catalogue.
    engine: Pi,
    providers: ResealReport,
    webhooks: ResealReport,
}

impl Workspaces {
    pub fn new(database: Database, forges: Forges, keyring: Option<Keyring>, engine: Pi) -> Self {
        Self {
            database,
            forges,
            keyring,
            engine,
            providers: ResealReport::new("model providers"),
            webhooks: ResealReport::new("webhooks"),
        }
    }

    /// Seals again to the current public key what a previous key or the symmetric key
    /// sealed, so that a rotation ends without a restart. A failure waits for the next tick.
    async fn reseal(&self) {
        let Some(keyring) = &self.keyring else {
            return;
        };
        self.providers
            .log(self.database.providers().reseal(keyring).await);
        self.webhooks
            .log(self.database.webhooks().reseal(keyring).await);
    }

    async fn workspace(&self, id: Uuid) -> PortResult<Workspace> {
        let store = self.database.profiles();
        let defaults = store.defaults(id).await.map_err(port)?;
        let profiles = store.profiles(id, EVERYTHING).await.map_err(port)?.items;
        let projects = self.database.projects().list(id).await.map_err(port)?;
        let quota = self
            .database
            .quotas()
            .of_workspace(id)
            .await
            .map_err(port)?;
        Ok(Workspace {
            id,
            quota,
            projects: projects
                .into_iter()
                .map(|project| (project.id, attached(project.repositories)))
                .collect(),
            defaults: defaults.and_then(|d| defaults_of(&d.settings, d.budget)),
            profiles: profiles
                .into_iter()
                .filter_map(|p| Some((p.name?, profile_of(&p.settings, p.budget))))
                .collect(),
        })
    }
}

fn attached(repositories: BTreeMap<RepoRef, bool>) -> BTreeSet<RepoRef> {
    let attached = repositories.into_iter().filter(|(_, attached)| *attached);
    attached.map(|(repo, _)| repo).collect()
}

impl scheduler::ports::Workspaces for Workspaces {
    async fn directory(&self) -> PortResult<Directory> {
        self.reseal().await;
        let holdings = self.forges.refresh().await?;
        let mut guards = self.database.repositories().guards().await.map_err(port)?;
        let mut directory = Directory::default();
        for holding in holdings {
            let workspace = match directory.workspaces.entry(holding.workspace_id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(self.workspace(holding.workspace_id).await?),
            };
            // Detached since the holdings were read, or attached by an earlier build of the UI.
            if workspace.projects_of(&holding.repo).next().is_none() {
                warn!(repository = %holding.repo, workspace = %holding.workspace_id, "the repository is in no project, leaving it out of this tick");
                continue;
            }
            if holding.usage == Usage::Managed {
                let of = (holding.workspace_id, holding.repo.clone());
                let Some(guard) = guards.remove(&of) else {
                    // Detached since the holdings were read.
                    continue;
                };
                let managed = Managed {
                    stay: Stay {
                        workspace: holding.workspace_id,
                        since: holding.attached_at,
                    },
                    connected: holding.connected,
                    settings: guard.settings,
                    workspace_paths: guard.workspace_paths,
                };
                directory.repositories.insert(holding.repo, managed);
            }
        }
        Ok(directory)
    }

    async fn mirror(&self, workspace: Uuid, repo: &RepoRef) -> PortResult<MirrorSpec> {
        self.forges.mirror(workspace, repo).await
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
        let opened = if provider.has_credential {
            let Some(keyring) = &self.keyring else {
                return Ok(Err(Unavailable::NoKeyFile));
            };
            match providers.credential(keyring, workspace, provider.id).await {
                Ok(opened) => opened,
                Err(ProviderError::Credential(_)) => return Ok(Err(Unavailable::Unreadable)),
                Err(error) => return Err(port(error)),
            }
        } else {
            None
        };
        // The credential opens only for the kind and base URL its own row holds: reading them
        // again from that row keeps a change between the two reads from sending it elsewhere.
        let (kind, base_url, credential) = match opened {
            Some(opened) => (opened.kind, opened.base_url, Some(opened.credential)),
            None => (provider.kind, provider.base_url, None),
        };
        let id = Model(choice.model.clone());
        let model = match (kind, credential) {
            (ProviderKind::AnthropicApiKey, Some(key)) => RunModel {
                prices: self.engine.prices(&id),
                access: ModelAccess::AnthropicApiKey(key),
                id,
            },
            (ProviderKind::ClaudeSubscription, Some(token)) => RunModel {
                prices: self.engine.prices(&id),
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
                        Some(Prices::flat(m.input_usd_per_mtok?, m.output_usd_per_mtok?))
                    });
                RunModel {
                    prices,
                    access: ModelAccess::OpenaiCompatible {
                        base_url: base_url.unwrap_or_default(),
                        key,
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

/// The defaults work can start under: a model for every role.
fn defaults_of(settings: &ProfileSettings, budget: Option<Budget>) -> Option<Defaults> {
    let models = models(settings);
    if models.len() < Role::ALL.len() {
        return None;
    }
    Some(Defaults {
        models,
        attempts: settings.attempts,
        budget,
    })
}

fn profile_of(settings: &ProfileSettings, budget: Option<Budget>) -> Profile {
    Profile {
        models: models(settings),
        attempts: settings.attempts,
        budget,
    }
}

#[cfg(test)]
mod tests {
    use domain::run::Usd;
    use std::num::NonZeroU32;
    use std::sync::LazyLock;

    use domain::secret::Secret;
    use scheduler::ports::Workspaces as _;
    use sqlx::PgPool;
    use store_postgres::budgets::BudgetSettings;
    use store_postgres::credentials::{OpeningKey, SealingKey};
    use store_postgres::profiles::ModelChoice as StoredChoice;
    use store_postgres::providers::{DeclaredModel, NewProvider};
    use store_postgres::quotas::QuotaException;
    use store_postgres::testing::attach;

    use domain::config::{AllowedHosts, Component};
    use domain::repository::RepositorySettings;

    use super::*;
    use crate::forges::Refusals;

    const HASH: &str =
        "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

    static OPENING: LazyLock<OpeningKey> = LazyLock::new(OpeningKey::generate);

    fn key() -> &'static SealingKey {
        OPENING.sealing_key()
    }

    fn keyring() -> Keyring {
        Keyring::new(OPENING.clone(), Vec::new(), None)
    }

    /// A workspace holding `acme/shop`, with an OpenAI-compatible provider.
    async fn acme(pool: &PgPool) -> (Database, Uuid, Uuid, Uuid) {
        let database = Database::from_pool(pool.clone());
        let owner = database
            .accounts()
            .make_super_admin("root@fournil.example", HASH, false)
            .await
            .unwrap()
            .user
            .id;
        let acme = database
            .workspaces()
            .create("acme", "Acme", owner, &[])
            .await
            .unwrap()
            .id;
        let shop = RepoRef::new("github.com", "acme/shop");
        attach(pool, acme, &shop, Usage::Managed, jiff::Timestamp::now()).await;
        let provider = database
            .providers()
            .create(
                key(),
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
            attempts: 3.try_into().unwrap(),
            budget_id: None,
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

    /// The scheduler's port, as the scheduler's role reaches `database`.
    async fn workspaces(database: Database, keyring: Option<Keyring>) -> Workspaces {
        let pool = store_postgres::testing::as_component(database.pool(), Component::Scheduler);
        let database = Database::from_pool(pool.await);
        let forges = Forges::new(
            database.clone(),
            keyring.clone(),
            AllowedHosts::default(),
            Refusals::default(),
        );
        Workspaces::new(database, forges, keyring, Pi::new("pi"))
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn reads_which_workspace_holds_a_repository_and_its_defaults(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        database
            .profiles()
            .set_defaults(acme, &settings(provider, &ModelRole::ALL))
            .await
            .unwrap();

        let directory = workspaces(database, None).await.directory().await.unwrap();

        let workspace = directory
            .workspace_of(&RepoRef::new("github.com", "acme/shop"))
            .unwrap();
        assert_eq!(workspace.id, acme);
        assert_eq!(workspace.defaults.as_ref().unwrap().models.len(), 3);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn reads_the_exception_of_the_user_who_created_a_workspace(pool: PgPool) {
        let (database, acme, _, _) = acme(&pool).await;
        let creator = database.quotas().of_workspace(acme).await.unwrap().holder;
        let exception = QuotaException {
            concurrent_runs: NonZeroU32::new(2),
            run_minutes: None,
        };
        let quotas = database.quotas();
        quotas.set_exception(creator, exception).await.unwrap();

        let directory = workspaces(database, None).await.directory().await.unwrap();

        let quota = directory.workspaces[&acme].quota;
        assert_eq!(quota.holder, creator);
        assert_eq!(quota.concurrent_runs, NonZeroU32::new(2));
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn reads_what_a_workspace_manages_apart_from_its_context(pool: PgPool) {
        let (database, acme, _, _) = acme(&pool).await;
        let docs = RepoRef::new("github.com", "acme/docs");
        attach(&pool, acme, &docs, Usage::Context, jiff::Timestamp::now()).await;

        let directory = workspaces(database, None).await.directory().await.unwrap();

        let shop = RepoRef::new("github.com", "acme/shop");
        assert!(directory.managed_by(acme).eq([&shop]));
        let projects = &directory.workspaces[&acme].projects;
        assert!(projects.values().eq([&[docs, shop.clone()].into()]));
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn reads_the_projects_a_repository_is_in(pool: PgPool) {
        let (database, acme, _, _) = acme(&pool).await;
        let shop = RepoRef::new("github.com", "acme/shop");
        let projects = database.projects();
        let default = projects.list(acme).await.unwrap()[0].id;
        let payments = projects.create(acme, "Payments").await.unwrap();
        let both = [default, payments].into();
        projects.assign(acme, &shop, &both).await.unwrap();

        let directory = workspaces(database, None).await.directory().await.unwrap();

        let workspace = directory.workspace_of(&shop).unwrap();
        assert_eq!(workspace.projects_of(&shop).collect::<BTreeSet<_>>(), both);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn reads_the_budget_two_profiles_share_as_one(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        let small = BudgetSettings {
            name: "small",
            per_ticket: None,
            daily: Some(Usd(20.0)),
        };
        let small = database.budgets().create(acme, small).await.unwrap().budget;
        let sharing = ProfileSettings {
            budget_id: Some(small.id),
            ..settings(provider, &[])
        };
        for name in ["fast", "careful"] {
            let created = database.profiles().create(acme, name, &sharing).await;
            created.unwrap();
        }

        let directory = workspaces(database, None).await.directory().await.unwrap();

        let budgets = directory.workspaces[&acme]
            .profiles
            .values()
            .map(|p| p.budget.clone());
        assert!(budgets.eq([Some(small.clone()), Some(small)]));
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn has_no_defaults_until_every_role_has_a_model(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        database
            .profiles()
            .set_defaults(acme, &settings(provider, &[ModelRole::Author]))
            .await
            .unwrap();

        let directory = workspaces(database, None).await.directory().await.unwrap();

        assert_eq!(directory.workspaces[&acme].defaults, None);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn opens_an_endpoints_key_with_its_declared_prices(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        let choice = ModelChoice {
            provider,
            model: "qwen3-coder".into(),
        };

        let model = workspaces(database, Some(keyring()))
            .await
            .model(acme, &choice)
            .await;

        assert_eq!(
            model.unwrap(),
            Ok(RunModel {
                id: Model("qwen3-coder".into()),
                access: ModelAccess::OpenaiCompatible {
                    base_url: "https://llm.example.com/v1".into(),
                    key: Some(Secret::new("ep-secret")),
                },
                prices: Some(Prices::flat(0.5, 2.0)),
            })
        );
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn cannot_open_a_sealed_credential_without_the_private_key_file(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        let choice = ModelChoice {
            provider,
            model: "qwen3-coder".into(),
        };

        let model = workspaces(database, None).await.model(acme, &choice).await;

        assert_eq!(model.unwrap(), Err(Unavailable::NoKeyFile));
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn cannot_open_a_credential_sealed_under_another_key(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        let choice = ModelChoice {
            provider,
            model: "qwen3-coder".into(),
        };
        let other = Keyring::new(OpeningKey::generate(), Vec::new(), None);

        let model = workspaces(database, Some(other))
            .await
            .model(acme, &choice)
            .await;

        assert_eq!(model.unwrap(), Err(Unavailable::Unreadable));
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn seals_again_to_the_current_key_before_reading_the_directory(pool: PgPool) {
        let (database, acme, provider, _) = acme(&pool).await;
        let current = OpeningKey::generate();
        let rotated = Keyring::new(current.clone(), vec![OPENING.clone()], None);

        workspaces(database.clone(), Some(rotated))
            .await
            .directory()
            .await
            .unwrap();

        let credential = database
            .providers()
            .credential(&Keyring::new(current, Vec::new(), None), acme, provider)
            .await
            .unwrap();
        assert_eq!(
            credential.map(|o| o.credential),
            Some(Secret::new("ep-secret"))
        );
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn hands_the_scheduler_the_paths_of_the_workspace_and_of_the_repository(pool: PgPool) {
        let (database, acme, _, _) = acme(&pool).await;
        let shop = RepoRef::new("github.com", "acme/shop");
        let settings = RepositorySettings {
            allowed_paths: vec!["infra/dev/**".into()],
            ..RepositorySettings::default()
        };
        let paths = ["infra/**".to_owned()];
        let repositories = database.repositories();
        repositories
            .update_settings(acme, &shop, &settings)
            .await
            .unwrap();
        database
            .workspaces()
            .set_sensitive_paths(acme, &paths)
            .await
            .unwrap();

        let directory = workspaces(database, None).await.directory().await.unwrap();

        let managed = &directory.repositories[&shop];
        assert_eq!(managed.workspace_paths, paths);
        assert_eq!(managed.settings, settings);
    }
}
