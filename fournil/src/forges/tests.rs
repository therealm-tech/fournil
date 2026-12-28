use domain::config::Component;
use domain::connection::CredentialFacts;
use sqlx::PgPool;
use store_postgres::testing::as_component;

use super::*;
use crate::testing::{TestWorkspace, gitlab, keyring, workspace};

const GITLAB: &str = "https://gitlab.example";

fn shop() -> RepoRef {
    RepoRef::new("gitlab.example", "acme/shop")
}

fn forges(pool: &PgPool, keyring: Option<Keyring>, hosts: &[&str]) -> Forges {
    let hosts = AllowedHosts(hosts.iter().map(|host| (*host).to_owned()).collect());
    Forges::new(
        Database::from_pool(pool.clone()),
        keyring,
        hosts,
        Refusals::default(),
    )
}

/// Attaches `acme/shop` to a workspace of its own, through a connection holding `token`.
async fn attached(pool: &PgPool, slug: &str, token: &str, usage: Usage) -> TestWorkspace {
    let created = workspace(pool, slug).await;
    let facts = CredentialFacts {
        account: "bot".to_owned(),
        scopes: Vec::new(),
        expires_at: None,
    };
    let connection = gitlab(pool, created, GITLAB, token, &facts).await;
    sqlx::query(
        "INSERT INTO connection_repositories (connection_id, repository_path, administered) \
         VALUES ($1, $2, true)",
    )
    .bind(connection.id)
    .bind(shop().path)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE forge_connections SET listed_at = now()")
        .execute(pool)
        .await
        .unwrap();
    Database::from_pool(pool.clone())
        .repositories()
        .attach(
            created.id,
            connection.id,
            usage,
            &[shop().path],
            jiff::Timestamp::now(),
        )
        .await
        .unwrap();
    created
}

async fn token(forges: &Forges) -> PortResult<String> {
    let remote = ChangeRequests::remote(forges, &shop()).await?;
    Ok(remote.token.expose().to_owned())
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn writes_with_the_credential_of_the_workspace_that_manages_the_repository(pool: PgPool) {
    attached(&pool, "labs", "labs-token", Usage::Context).await;
    let acme = attached(&pool, "acme", "acme-token", Usage::Managed).await;
    let forges = forges(&pool, Some(keyring()), &["gitlab.example"]);

    forges.refresh().await.unwrap();

    assert_eq!(token(&forges).await.unwrap(), "acme-token");
    assert_eq!(forges.holder(&shop()).unwrap(), acme.id);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn writes_nothing_to_a_repository_only_read_as_context(pool: PgPool) {
    attached(&pool, "acme", "acme-token", Usage::Context).await;
    let forges = forges(&pool, Some(keyring()), &["gitlab.example"]);
    forges.refresh().await.unwrap();

    let remote = token(&forges).await;

    assert!(matches!(remote, Err(PortError::Denied(_))), "{remote:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn mirrors_nothing_for_a_workspace_that_did_not_attach_the_repository(pool: PgPool) {
    attached(&pool, "acme", "acme-token", Usage::Managed).await;
    let labs = workspace(&pool, "labs").await;
    let forges = forges(&pool, Some(keyring()), &["gitlab.example"]);
    forges.refresh().await.unwrap();

    let mirror = forges.mirror(labs.id, &shop()).await;

    assert!(matches!(mirror, Err(PortError::Denied(_))), "{mirror:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_serving_a_detached_repository_at_the_next_refresh(pool: PgPool) {
    let acme = attached(&pool, "acme", "acme-token", Usage::Managed).await;
    let forges = forges(&pool, Some(keyring()), &["gitlab.example"]);
    forges.refresh().await.unwrap();
    let repositories = Database::from_pool(pool.clone()).repositories();
    repositories
        .detach(acme.id, &shop(), jiff::Timestamp::now())
        .await
        .unwrap();

    forges.refresh().await.unwrap();

    let remote = token(&forges).await;
    assert!(matches!(remote, Err(PortError::Denied(_))), "{remote:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn sends_no_credential_to_a_gitlab_instance_the_operator_does_not_allow(pool: PgPool) {
    attached(&pool, "acme", "acme-token", Usage::Managed).await;
    let forges = forges(&pool, Some(keyring()), &["other.example"]);
    forges.refresh().await.unwrap();

    let remote = token(&forges).await;

    assert!(matches!(remote, Err(PortError::Denied(_))), "{remote:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn serves_no_repository_without_a_key(pool: PgPool) {
    attached(&pool, "acme", "acme-token", Usage::Managed).await;
    let forges = forges(&pool, None, &["gitlab.example"]);

    let held = forges.refresh().await.unwrap();

    let remote = token(&forges).await;
    assert_eq!(held.len(), 1);
    assert!(matches!(remote, Err(PortError::Denied(_))), "{remote:?}");
}

#[test]
fn allows_only_https_on_an_allowed_host() {
    let hosts = AllowedHosts(vec!["gitlab.example".to_owned()]);

    let allowed = [
        "https://gitlab.example",
        "http://gitlab.example",
        "https://gitlab.example:8443",
        "https://other.example",
    ]
    .map(|url| allows(&hosts, url));

    assert_eq!(allowed, [true, false, false, false]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_what_is_pinned_on_its_workspace_while_another_takes_the_repository(pool: PgPool) {
    let acme = attached(&pool, "acme", "acme-token", Usage::Managed).await;
    let forges = forges(&pool, Some(keyring()), &["gitlab.example"]);
    let pinned = forges.pinned().await.unwrap();
    Database::from_pool(pool.clone())
        .repositories()
        .detach(acme.id, &shop(), jiff::Timestamp::now())
        .await
        .unwrap();
    attached(&pool, "labs", "labs-token", Usage::Managed).await;

    let next = forges.pinned().await.unwrap();

    assert_eq!(token(&pinned).await.unwrap(), "acme-token");
    assert_eq!(token(&next).await.unwrap(), "labs-token");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn routes_the_repositories_with_the_publisher_s_role(pool: PgPool) {
    attached(&pool, "acme", "acme-token", Usage::Managed).await;
    let publisher = as_component(&pool, Component::Publisher).await;
    let forges = forges(&publisher, Some(keyring()), &["gitlab.example"]);

    let pinned = forges.pinned().await.unwrap();

    assert_eq!(token(&pinned).await.unwrap(), "acme-token");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn serves_no_repository_through_a_connection_its_forge_refused(pool: PgPool) {
    attached(&pool, "acme", "acme-token", Usage::Managed).await;
    sqlx::query("UPDATE forge_connections SET unusable_reason = 'revoked'")
        .execute(&pool)
        .await
        .unwrap();
    let forges = forges(&pool, Some(keyring()), &["gitlab.example"]);

    let held = forges.refresh().await.unwrap();

    let remote = token(&forges).await;
    assert!(!held[0].connected);
    assert!(matches!(remote, Err(PortError::Denied(_))), "{remote:?}");
}

#[test]
fn notes_once_the_connections_a_forge_refuses() {
    let refusals = Refusals::default();
    let [refused, down] = [1, 2].map(Uuid::from_u128);
    refusals.note::<()>(refused, &Err(PortError::Denied("401".into())));
    refusals.note::<()>(refused, &Err(PortError::Denied("401".into())));
    refusals.note::<()>(down, &Err(PortError::Transient("502".into())));

    let taken = [refusals.take(), refusals.take()];

    assert_eq!(taken, [vec![refused], vec![]]);
}
