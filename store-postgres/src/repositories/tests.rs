use domain::config::Component;
use jiff::SignedDuration;

use super::*;
use crate::connections::{CheckBefore, ForgeConnections, Switch};
use crate::providers::tests::workspace;
use crate::testing::{as_component, attach, connection_to};
use crate::workspaces::Workspaces;

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

fn at(hour: i64) -> Timestamp {
    "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_hours(hour)
}

/// Past the database's clock, which may run ahead of this one.
fn soon() -> Timestamp {
    Timestamp::now() + SignedDuration::from_mins(1)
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
        .list_due(soon(), 10)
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

fn tools_image() -> ToolsImage {
    ToolsImage::parse(&format!("ghcr.io/acme/tools@sha256:{}", "0a".repeat(32))).unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn gives_back_the_tooling_of_a_repository(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    let repositories = repositories(&pool).await;
    for tooling in [
        Tooling::Image(tools_image()),
        Tooling::None,
        Tooling::Default,
    ] {
        let settings = RepositorySettings {
            tooling: tooling.clone(),
            ..RepositorySettings::default()
        };

        let updated = repositories.update_settings(acme, &shop(), &settings).await;

        assert!(updated.unwrap());
        let holdings = repositories.holdings().await.unwrap();
        assert_eq!(holdings[0].settings.tooling, tooling);
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn gives_no_tooling_for_an_image_it_would_not_take(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(1)).await;
    sqlx::raw_sql("UPDATE workspace_repositories SET tooling = 'image', tools_image = 'debian'")
        .execute(&pool)
        .await
        .unwrap();

    let holdings = repositories(&pool).await.holdings().await.unwrap();

    assert_eq!(holdings[0].settings.tooling, Tooling::None);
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
        priority_labels: vec!["P0".into(), "P1".into()],
        allowed_paths: vec!["docs/**".into()],
        tooling: Tooling::Image(tools_image()),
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
        .list_due(soon(), 1)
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
    let due = scheduler.list_due(soon(), 1).await.unwrap();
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

/// Another connection of the workspace to the shop's forge, listed at noon, which reaches the shop.
async fn second(pool: &PgPool, workspace: Uuid, name: &str, app: bool, administered: bool) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO forge_connections (id, workspace_id, display_name, connection_kind, web_url, \
         app_id, recipient, encapsulated_key, ciphertext, account_name, checked_at, listed_at) \
         VALUES ($1, $2, $3, $4, $5, $6, '', '', '', 'bot', now(), $7)",
    )
    .bind(id)
    .bind(workspace)
    .bind(name)
    .bind(if app { "github_app" } else { "github_token" })
    .bind(shop().forge.web_url())
    .bind(app.then_some(1_i64))
    .bind(offset(at(0)))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO connection_repositories VALUES ($1, $2, $3)")
        .bind(id)
        .bind(shop().path)
        .bind(administered)
        .execute(pool)
        .await
        .unwrap();
    id
}

/// A workspace that manages the shop through a connection its forge refused since.
async fn refused(pool: &PgPool) -> (Uuid, Uuid) {
    let (acme, _) = workspace(pool, "acme").await;
    attach(pool, acme, &shop(), Usage::Managed, at(0)).await;
    let connection = connection_to(pool, acme, &shop()).await;
    refuse(pool, connection).await;
    (acme, connection)
}

async fn refuse(pool: &PgPool, connection: Uuid) {
    sqlx::query("UPDATE forge_connections SET unusable_reason = 'revoked' WHERE id = $1")
        .bind(connection)
        .execute(pool)
        .await
        .unwrap();
}

/// Switches as the scheduler's role does, and returns the connection of each repository held then.
async fn switched(pool: &PgPool) -> (Vec<Switch>, Vec<Uuid>) {
    let pool = as_component(pool, Component::Scheduler).await;
    let connections = ForgeConnections::new(pool.clone());
    let mut switches = Vec::new();
    for workspace in connections.to_switch(at(0)).await.unwrap() {
        let done = connections.switch_unusable(workspace, at(0)).await;
        switches.extend(done.unwrap());
    }
    let holdings = Repositories::new(pool).holdings().await.unwrap();
    (switches, holdings.iter().map(|h| h.connection_id).collect())
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn switches_a_repository_to_the_app_that_reaches_it_too(pool: PgPool) {
    let (acme, lost) = refused(&pool).await;
    second(&pool, acme, "token", false, true).await;
    let app = second(&pool, acme, "app", true, true).await;

    let (switches, connections) = switched(&pool).await;

    assert_eq!(connections, [app]);
    let [switch] = &switches[..] else {
        panic!("{switches:?}")
    };
    assert_eq!((switch.from, switch.to), (lost, app));
    assert_eq!(switch.repositories, [shop().path]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_the_connection_that_serves(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(0)).await;
    let own = connection_to(&pool, acme, &shop()).await;
    second(&pool, acme, "app", true, true).await;

    let switched = switched(&pool).await;

    assert_eq!(switched, (vec![], vec![own]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn never_switches_to_the_connection_of_another_workspace(pool: PgPool) {
    let (_, lost) = refused(&pool).await;
    let (labs, _) = workspace(&pool, "labs").await;
    second(&pool, labs, "app", true, true).await;

    let switched = switched(&pool).await;

    assert_eq!(switched, (vec![], vec![lost]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn manages_no_repository_through_an_account_that_does_not_administer_it(pool: PgPool) {
    let (acme, lost) = refused(&pool).await;
    second(&pool, acme, "token", false, false).await;

    let switched = switched(&pool).await;

    assert_eq!(switched, (vec![], vec![lost]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn switches_to_no_connection_that_may_not_serve(pool: PgPool) {
    let (acme, lost) = refused(&pool).await;
    let unusable = second(&pool, acme, "refused", false, true).await;
    refuse(&pool, unusable).await;
    let expired = second(&pool, acme, "expired", false, true).await;
    let stale = second(&pool, acme, "stale", false, true).await;
    let elsewhere = second(&pool, acme, "elsewhere", false, true).await;
    for (change, connection) in [
        ("expires_at = '2000-01-01Z'", expired),
        ("listed_at = '2000-01-01Z'", stale),
        ("web_url = 'https://other.example'", elsewhere),
    ] {
        let change = format!("UPDATE forge_connections SET {change} WHERE id = $1");
        sqlx::query(sqlx::AssertSqlSafe(change))
            .bind(connection)
            .execute(&pool)
            .await
            .unwrap();
    }

    let switched = switched(&pool).await;

    assert_eq!(switched, (vec![], vec![lost]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn hands_the_repositories_of_a_deleted_connection_to_another_that_reaches_them(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(0)).await;
    let own = connection_to(&pool, acme, &shop()).await;
    let app = second(&pool, acme, "app", true, true).await;
    let ui = as_component(&pool, Component::Ui).await;

    let connections = ForgeConnections::new(ui.clone());
    connections.delete(acme, own, at(0)).await.unwrap();

    let stays = Repositories::new(ui).stays(acme).await.unwrap();
    assert_eq!(
        (stays[0].connection_id, stays[0].detached_at),
        (Some(app), None)
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn counts_what_another_connection_would_take_over(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    attach(&pool, acme, &shop(), Usage::Managed, at(0)).await;
    let own = connection_to(&pool, acme, &shop()).await;
    second(&pool, acme, "app", true, true).await;
    let connections = ForgeConnections::new(as_component(&pool, Component::Ui).await);

    let switchable = connections.switchable(acme, at(0)).await.unwrap();

    assert_eq!(switchable, [(own, 1)].into());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn checks_sooner_a_connection_its_repositories_wait_for(pool: PgPool) {
    let (acme, lost) = refused(&pool).await;
    let idle = second(&pool, acme, "idle", false, true).await;
    refuse(&pool, idle).await;
    let before = CheckBefore {
        any: at(-24 * 365),
        awaited: soon(),
        refused: &[],
    };
    let connections = ForgeConnections::new(as_component(&pool, Component::Scheduler).await);

    let due = connections.due(before, 10).await.unwrap();

    let due: Vec<_> = due.iter().map(|due| due.id).collect();
    assert_eq!(due, [lost]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn switches_or_leaves_a_repository_whose_substitute_is_deleted_meanwhile(pool: PgPool) {
    let (acme, lost) = refused(&pool).await;
    let scheduler = ForgeConnections::new(as_component(&pool, Component::Scheduler).await);
    let ui = ForgeConnections::new(as_component(&pool, Component::Ui).await);
    for round in 0..10 {
        let app = second(&pool, acme, "app", true, true).await;

        let (switched, deleted) = tokio::join!(
            scheduler.switch_unusable(acme, at(0)),
            ui.delete(acme, app, at(0))
        );

        assert!(
            switched.is_ok() && deleted.is_ok(),
            "{round}: {switched:?} {deleted:?}"
        );
        sqlx::query("UPDATE workspace_repositories SET connection_id = $1, detached_at = NULL")
            .bind(lost)
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn switches_and_deletes_a_workspace_without_blocking_each_other(pool: PgPool) {
    let scheduler = ForgeConnections::new(as_component(&pool, Component::Scheduler).await);
    let ui = Workspaces::new(as_component(&pool, Component::Ui).await);
    for round in 0..10 {
        let (acme, _) = workspace(&pool, &format!("acme-{round}")).await;
        attach(&pool, acme, &shop(), Usage::Managed, at(0)).await;
        refuse(&pool, connection_to(&pool, acme, &shop()).await).await;
        second(&pool, acme, "app", true, true).await;

        let (switched, deleted) = tokio::join!(
            scheduler.switch_unusable(acme, at(0)),
            ui.delete(acme, at(0))
        );

        assert!(
            switched.is_ok() && deleted.is_ok(),
            "{round}: {switched:?} {deleted:?}"
        );
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn names_who_managed_a_repository_at_each_time(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let (labs, _) = workspace(&pool, "labs").await;
    attach(&pool, labs, &shop(), Usage::Context, at(1)).await;
    attach(&pool, acme, &shop(), Usage::Managed, at(2)).await;
    let repositories = Repositories::new(pool.clone());
    sqlx::query("UPDATE workspace_repositories SET detached_at = $1 WHERE workspace_id = $2")
        .bind(offset(at(4)))
        .bind(acme)
        .execute(&pool)
        .await
        .unwrap();
    attach(&pool, globex, &shop(), Usage::Managed, at(6)).await;

    let mut managers = Vec::new();
    for hour in [1, 3, 5, 7] {
        managers.push(repositories.manager_at(&shop(), at(hour)).await.unwrap());
    }

    assert_eq!(managers, [None, Some(acme), None, Some(globex)]);
}
