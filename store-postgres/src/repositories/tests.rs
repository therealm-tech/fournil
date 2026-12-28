use domain::config::Component;
use jiff::SignedDuration;

use super::*;
use crate::connections::ForgeConnections;
use crate::providers::tests::workspace;
use crate::testing::{as_component, attach, connection_to};

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

fn at(hour: i64) -> Timestamp {
    "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_hours(hour)
}

fn shop() -> RepoRef {
    RepoRef::new("github.com", "acme/shop")
}

fn paths(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| (*p).to_owned()).collect()
}

/// The repositories, as the UI's role reaches them.
async fn repositories(pool: &PgPool) -> Repositories {
    Repositories::new(as_component(pool, Component::Ui).await)
}

/// What each connection reaches, listed as the scheduler's role does.
async fn list(pool: &PgPool, listed: &[(&str, bool)]) {
    let pool = as_component(pool, Component::Scheduler).await;
    let due = ForgeConnections::new(pool.clone())
        .list_due(Timestamp::now(), 10)
        .await
        .unwrap();
    let listed: Vec<_> = listed
        .iter()
        .map(|(path, administered)| ReachableRepository {
            path: (*path).to_owned(),
            administered: *administered,
        })
        .collect();
    for due in due {
        Repositories::new(pool.clone())
            .record_listing(&due, &listed, at(0), Timestamp::now())
            .await
            .unwrap();
    }
}

fn held(holdings: &[Holding]) -> Vec<(Uuid, &str, Usage)> {
    holdings
        .iter()
        .map(|h| (h.workspace_id, h.repo.path.as_str(), h.usage))
        .collect()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn attaches_several_repositories_at_once(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let connection = connection_to(&pool, acme, &shop()).await;
    list(&pool, &[("acme/blog", true), ("acme/shop", true)]).await;
    let repositories = repositories(&pool).await;

    repositories
        .attach(
            acme,
            connection,
            Usage::Managed,
            &paths(&["acme/blog", "acme/shop"]),
            at(1),
        )
        .await
        .unwrap();

    let holdings = repositories.holdings().await.unwrap();
    assert_eq!(
        held(&holdings),
        [
            (acme, "acme/blog", Usage::Managed),
            (acme, "acme/shop", Usage::Managed)
        ]
    );
    assert!(holdings.iter().all(|h| h.connection_id == connection
        && h.repo.forge == shop().forge
        && h.settings == RepositorySettings::default()));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn attaches_none_when_one_cannot_be(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let connection = connection_to(&pool, acme, &shop()).await;
    let repositories = repositories(&pool).await;

    let attached = repositories
        .attach(
            acme,
            connection,
            Usage::Managed,
            &paths(&["acme/shop", "acme/secret"]),
            at(1),
        )
        .await;

    assert!(
        matches!(&attached, Err(AttachError::Unreachable(p)) if p == "acme/secret"),
        "{attached:?}"
    );
    assert_eq!(repositories.holdings().await.unwrap(), []);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_a_context_repository_only_another_workspace_reaches(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let own = connection_to(&pool, acme, &shop()).await;
    let plans = RepoRef::new("github.com", "globex/plans");
    connection_to(&pool, globex, &plans).await;

    let attached = repositories(&pool)
        .await
        .attach(acme, own, Usage::Context, &[plans.path], at(1))
        .await;

    assert!(
        matches!(&attached, Err(AttachError::Unreachable(p)) if p == "globex/plans"),
        "{attached:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_the_connection_of_another_workspace(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let theirs = connection_to(&pool, globex, &shop()).await;
    let repositories = repositories(&pool).await;

    let attached = repositories
        .attach(acme, theirs, Usage::Context, &[shop().path], at(1))
        .await;

    assert!(
        matches!(attached, Err(AttachError::UnknownConnection)),
        "{attached:?}"
    );
    let candidates = repositories.candidates(acme, theirs, "", WINDOW).await;
    assert_eq!(candidates.unwrap(), None);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn lets_only_an_administrator_manage_a_repository(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let connection = connection_to(&pool, acme, &shop()).await;
    list(&pool, &[("acme/shop", false)]).await;
    let repositories = repositories(&pool).await;

    let managed = repositories
        .attach(acme, connection, Usage::Managed, &[shop().path], at(1))
        .await;

    assert!(
        matches!(&managed, Err(AttachError::NotAdministered(p)) if p == "acme/shop"),
        "{managed:?}"
    );
    let context = repositories
        .attach(acme, connection, Usage::Context, &[shop().path], at(1))
        .await;
    assert!(context.is_ok(), "{context:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_to_manage_what_another_workspace_manages(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    let connection = connection_to(&pool, globex, &shop()).await;

    let attached = repositories(&pool)
        .await
        .attach(globex, connection, Usage::Managed, &[shop().path], at(2))
        .await;

    assert!(
        matches!(&attached, Err(AttachError::HeldElsewhere(p)) if p == "acme/shop"),
        "{attached:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn lets_several_workspaces_read_one_repository(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let (initech, _) = workspace(&pool, "initech").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;

    attach(&pool, globex, &shop(), Usage::Context, at(2)).await;
    attach(&pool, initech, &shop(), Usage::Context, at(2)).await;

    let holdings = repositories(&pool).await.holdings().await.unwrap();
    assert_eq!(
        held(&holdings),
        [
            (acme, "acme/shop", Usage::Managed),
            (globex, "acme/shop", Usage::Context),
            (initech, "acme/shop", Usage::Context)
        ]
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_the_stay_and_the_settings_of_a_repository_attached_again(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    let repositories = repositories(&pool).await;
    let settings = RepositorySettings {
        concurrency: NonZeroU32::new(3).unwrap(),
        auto_merge: true,
        allowed_authors: Some(vec!["ada".into()]),
        sensitive_paths: vec!["infra/**".into()],
    };
    let updated = repositories.update_settings(acme, &shop(), &settings).await;

    attach(&pool, acme, &shop(), Usage::Managed, at(2)).await;

    assert!(updated.unwrap());
    let holdings = repositories.holdings().await.unwrap();
    assert_eq!(holdings.len(), 1);
    assert_eq!(
        (&holdings[0].settings, holdings[0].attached_at),
        (&settings, at(1))
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_to_change_the_usage_of_an_attached_repository(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Context, at(1)).await;
    let connection = connection_to(&pool, acme, &shop()).await;

    let attached = repositories(&pool)
        .await
        .attach(acme, connection, Usage::Managed, &[shop().path], at(2))
        .await;

    assert!(
        matches!(&attached, Err(AttachError::OtherUsage(p)) if p == "acme/shop"),
        "{attached:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn changes_no_settings_of_another_workspaces_repository(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    attach(&pool, globex, &shop(), Usage::Context, at(1)).await;
    let settings = RepositorySettings {
        auto_merge: true,
        ..RepositorySettings::default()
    };

    let updated = repositories(&pool)
        .await
        .update_settings(globex, &shop(), &settings)
        .await;

    assert!(!updated.unwrap());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_the_stay_of_a_detached_repository(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    let repositories = repositories(&pool).await;

    let detached = repositories.detach(acme, &shop(), at(2)).await;

    assert!(detached.unwrap());
    let stays = repositories.stays(acme).await.unwrap();
    assert_eq!(stays.len(), 1);
    assert_eq!(stays[0].detached_at, Some(at(2)));
    assert_eq!(repositories.holdings().await.unwrap(), []);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn dates_a_holding_from_its_latest_attachment(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    let repositories = repositories(&pool).await;
    repositories.detach(acme, &shop(), at(2)).await.unwrap();
    attach(&pool, acme, &shop(), Usage::Managed, at(3)).await;

    let holdings = repositories.holdings().await.unwrap();

    let since: Vec<_> = holdings.iter().map(|h| h.attached_at).collect();
    assert_eq!(since, [at(3)]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn detaches_the_repositories_of_a_deleted_connection(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    let connection = connection_to(&pool, acme, &shop()).await;
    let ui = as_component(&pool, Component::Ui).await;

    ForgeConnections::new(ui.clone())
        .delete(acme, connection, at(2))
        .await
        .unwrap();

    let stays = Repositories::new(ui).stays(acme).await.unwrap();
    assert_eq!(
        (stays[0].connection_id, stays[0].detached_at),
        (None, Some(at(2)))
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn shows_what_a_workspace_may_attach(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let connection = connection_to(&pool, acme, &shop()).await;
    list(
        &pool,
        &[
            ("acme/blog", true),
            ("acme/docs", false),
            ("acme/shop", true),
            ("ops/dns", true),
        ],
    )
    .await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    let blog = RepoRef::new("github.com", "acme/blog");
    attach(&pool, globex, &blog, Usage::Managed, at(1)).await;

    let page = repositories(&pool)
        .await
        .candidates(acme, connection, "ACME/", WINDOW)
        .await
        .unwrap()
        .unwrap();

    let candidate = |path: &str, administered, attached_as, managed_elsewhere| Candidate {
        path: path.to_owned(),
        administered,
        attached_as,
        managed_elsewhere,
    };
    assert_eq!(
        page,
        Page {
            items: vec![
                candidate("acme/blog", true, None, true),
                candidate("acme/docs", false, None, false),
                candidate("acme/shop", true, Some(Usage::Managed), false),
            ],
            total: 3
        }
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn leaves_out_of_a_listing_a_path_that_leaves_its_directory(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let connection = connection_to(&pool, acme, &shop()).await;

    list(&pool, &[("../../etc", true), ("acme/blog", true)]).await;

    let page = repositories(&pool)
        .await
        .candidates(acme, connection, "", WINDOW)
        .await
        .unwrap()
        .unwrap();
    let listed: Vec<_> = page.items.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(listed, ["acme/blog"]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn drops_a_listing_made_with_a_replaced_credential(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let connection = connection_to(&pool, acme, &shop()).await;
    let due = ForgeConnections::new(pool.clone())
        .list_due(Timestamp::now(), 1)
        .await
        .unwrap()
        .remove(0);
    sqlx::query("UPDATE forge_connections SET ciphertext = 'other'")
        .execute(&pool)
        .await
        .unwrap();
    let repositories = Repositories::new(pool.clone());

    repositories
        .record_listing(&due, &[], at(0), at(1))
        .await
        .unwrap();

    let page = repositories
        .candidates(acme, connection, "", WINDOW)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.total, 1);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn attaches_nothing_from_a_list_the_forge_refuses_to_give_again(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let connection = connection_to(&pool, acme, &shop()).await;
    let scheduler = ForgeConnections::new(as_component(&pool, Component::Scheduler).await);
    let due = scheduler.list_due(Timestamp::now(), 1).await.unwrap();
    scheduler
        .postpone_listing(&due[0], at(1), true)
        .await
        .unwrap();

    let attached = attach_shop(&pool, acme, connection, at(0)).await;

    assert!(
        matches!(attached, Err(AttachError::Unreachable(_))),
        "{attached:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn attaches_nothing_from_a_list_made_too_long_ago(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let connection = connection_to(&pool, acme, &shop()).await;
    list(&pool, &[("acme/shop", true)]).await;

    let attached = attach_shop(&pool, acme, connection, at(2)).await;

    assert!(
        matches!(attached, Err(AttachError::Unreachable(_))),
        "{attached:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn attaches_no_more_repositories_than_a_workspace_may_hold(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let connection = connection_to(&pool, acme, &shop()).await;
    let names: Vec<_> = (0..=MAX_ATTACHED).map(|n| format!("acme/r{n}")).collect();
    let listed: Vec<_> = names.iter().map(|name| (name.as_str(), true)).collect();
    list(&pool, &listed).await;
    let repositories = repositories(&pool).await;
    let (first, last) = names.split_at(names.len() - 1);
    repositories
        .attach(acme, connection, Usage::Context, first, at(0))
        .await
        .unwrap();

    let attached = repositories
        .attach(acme, connection, Usage::Context, last, at(0))
        .await;

    assert!(
        matches!(attached, Err(AttachError::TooMany)),
        "{attached:?}"
    );
}

async fn attach_shop(
    pool: &PgPool,
    workspace: Uuid,
    connection: Uuid,
    now: Timestamp,
) -> Result<(), AttachError> {
    repositories(pool)
        .await
        .attach(
            workspace,
            connection,
            Usage::Managed,
            &paths(&["acme/shop"]),
            now,
        )
        .await
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn begins_a_stay_no_earlier_than_the_last_one_ended(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let acmes = connection_to(&pool, acme, &shop()).await;
    let globexes = connection_to(&pool, globex, &shop()).await;
    attach_shop(&pool, acme, acmes, at(0)).await.unwrap();
    let repositories = repositories(&pool).await;
    repositories.detach(acme, &shop(), at(3)).await.unwrap();

    attach_shop(&pool, globex, globexes, at(1)).await.unwrap();

    assert_eq!(
        repositories.stays(globex).await.unwrap()[0].attached_at,
        at(3)
    );
}
