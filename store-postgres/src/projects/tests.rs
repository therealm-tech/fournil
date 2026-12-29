use domain::config::Component;
use domain::repository::Usage;
use jiff::Timestamp;

use super::*;
use crate::providers::tests::workspace;
use crate::repositories::Repositories;
use crate::testing::{as_component, attach};

fn shop() -> RepoRef {
    RepoRef::new("github.com", "acme/shop")
}

/// The projects, as the UI's role reaches them.
async fn projects(pool: &PgPool) -> Projects {
    Projects::new(as_component(pool, Component::Ui).await)
}

/// A workspace that manages the shop, its default project, and the project `Payments`.
async fn acme(pool: &PgPool) -> (Projects, Uuid, Uuid, Uuid) {
    let (acme, _) = workspace(pool, "acme").await;
    attach(pool, acme, &shop(), Usage::Managed, Timestamp::now()).await;
    let projects = projects(pool).await;
    let default = projects.list(acme).await.unwrap()[0].id;
    let payments = projects.create(acme, "Payments").await.unwrap();
    (projects, acme, default, payments)
}

/// A run in progress on the shop.
async fn run_on_the_shop(pool: &PgPool, workspace: Uuid) {
    sqlx::query(
        "INSERT INTO runs (run_id, workspace_id, quota_holder, forge, repository_path, issue, recipient, \
         announcement, cause, claimed_at, runner_id, renewed_at) \
         VALUES ('r1', $1, $1, 'github.com', 'acme/shop', 1, '', '{}', '{}', now(), gen_random_uuid(), now())",
    )
    .bind(workspace)
    .execute(pool)
    .await
    .unwrap();
}

/// The projects that hold `repo`, by name.
async fn holding(projects: &Projects, workspace: Uuid, repo: &RepoRef) -> Vec<String> {
    let projects = projects.list(workspace).await.unwrap();
    projects
        .into_iter()
        .filter(|project| project.repositories.contains_key(repo))
        .map(|project| project.name)
        .collect()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn puts_an_attached_repository_in_the_default_project(pool: PgPool) {
    let (projects, acme, _, _) = acme(&pool).await;

    let listed = projects.list(acme).await.unwrap();

    let listed: Vec<_> = listed
        .into_iter()
        .map(|p| (p.is_default, p.repositories))
        .collect();
    assert_eq!(
        listed,
        [(true, [(shop(), true)].into()), (false, BTreeMap::new())]
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn puts_a_repository_in_two_projects(pool: PgPool) {
    let (projects, acme, default, payments) = acme(&pool).await;

    projects
        .assign(acme, &shop(), &[default, payments].into())
        .await
        .unwrap();

    assert_eq!(holding(&projects, acme, &shop()).await.len(), 2);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn returns_a_repository_in_no_project_to_the_default_one(pool: PgPool) {
    let (projects, acme, default, payments) = acme(&pool).await;
    let only = [payments].into();
    projects.assign(acme, &shop(), &only).await.unwrap();

    projects.assign(acme, &shop(), &[].into()).await.unwrap();

    let listed = projects.list(acme).await.unwrap();
    assert_eq!(listed[0].id, default);
    assert!(listed[0].repositories.contains_key(&shop()));
    assert!(listed[1].repositories.is_empty());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn returns_the_repositories_of_a_deleted_project_to_the_default_one(pool: PgPool) {
    let (projects, acme, default, payments) = acme(&pool).await;
    let only = [payments].into();
    projects.assign(acme, &shop(), &only).await.unwrap();

    let deleted = projects.delete(acme, payments).await.unwrap();

    assert!(deleted);
    let listed = projects.list(acme).await.unwrap();
    let listed: Vec<_> = listed
        .iter()
        .map(|p| (p.id, p.repositories.len()))
        .collect();
    assert_eq!(listed, [(default, 1)]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_a_repository_in_its_project_while_a_run_is_in_progress(pool: PgPool) {
    let (projects, acme, _, payments) = acme(&pool).await;
    run_on_the_shop(&pool, acme).await;

    let left = projects.assign(acme, &shop(), &[payments].into()).await;

    assert!(
        matches!(&left, Err(ProjectError::RunInProgress(path)) if path == "acme/shop"),
        "{left:?}"
    );
    assert_eq!(holding(&projects, acme, &shop()).await, ["acme"]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn adds_a_repository_to_a_project_while_a_run_is_in_progress(pool: PgPool) {
    let (projects, acme, default, payments) = acme(&pool).await;
    run_on_the_shop(&pool, acme).await;

    let joined = projects
        .assign(acme, &shop(), &[default, payments].into())
        .await;

    assert!(joined.is_ok(), "{joined:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn lets_a_repository_go_once_its_run_ended(pool: PgPool) {
    let (projects, acme, _, payments) = acme(&pool).await;
    run_on_the_shop(&pool, acme).await;
    sqlx::query("UPDATE runs SET ended_at = now()")
        .execute(&pool)
        .await
        .unwrap();

    let left = projects.assign(acme, &shop(), &[payments].into()).await;

    assert!(left.is_ok(), "{left:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_a_project_while_a_run_is_in_progress_on_its_repository(pool: PgPool) {
    let (projects, acme, default, payments) = acme(&pool).await;
    let both = [default, payments].into();
    projects.assign(acme, &shop(), &both).await.unwrap();
    run_on_the_shop(&pool, acme).await;

    let deleted = projects.delete(acme, payments).await;

    assert!(
        matches!(&deleted, Err(ProjectError::RunInProgress(path)) if path == "acme/shop"),
        "{deleted:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn never_deletes_the_default_project(pool: PgPool) {
    let (projects, acme, default, _) = acme(&pool).await;

    let deleted = projects.delete(acme, default).await;

    assert!(matches!(deleted, Err(ProjectError::Default)), "{deleted:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn deletes_the_former_default_project_once_another_took_its_place(pool: PgPool) {
    let (projects, acme, default, payments) = acme(&pool).await;
    projects.make_default(acme, payments).await.unwrap();

    let deleted = projects.delete(acme, default).await.unwrap();

    assert!(deleted);
    assert_eq!(holding(&projects, acme, &shop()).await, ["Payments"]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_the_default_project_when_the_new_one_is_unknown(pool: PgPool) {
    let (projects, acme, default, _) = acme(&pool).await;

    let changed = projects.make_default(acme, Uuid::now_v7()).await;

    assert!(matches!(changed, Err(ProjectError::UnknownProject)));
    let listed = projects.list(acme).await.unwrap();
    assert!(listed[0].is_default && listed[0].id == default);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_a_name_another_project_has_in_another_case(pool: PgPool) {
    let (projects, acme, default, _) = acme(&pool).await;

    let renamed = projects.rename(acme, default, "PAYMENTS").await;

    assert!(
        matches!(renamed, Err(ProjectError::NameTaken)),
        "{renamed:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_one_project_too_many(pool: PgPool) {
    let (projects, acme, _, _) = acme(&pool).await;
    for n in 2..MAX_PROJECTS {
        projects.create(acme, &format!("p{n}")).await.unwrap();
    }

    let created = projects.create(acme, "one more").await;

    assert!(matches!(created, Err(ProjectError::TooMany)), "{created:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn puts_no_repository_in_the_project_of_another_workspace(pool: PgPool) {
    let (projects, acme, _, _) = acme(&pool).await;
    let (globex, _) = workspace(&pool, "globex").await;
    let theirs = projects.list(globex).await.unwrap()[0].id;

    let assigned = projects.assign(acme, &shop(), &[theirs].into()).await;

    assert!(matches!(assigned, Err(ProjectError::UnknownProject)));
    assert_eq!(holding(&projects, globex, &shop()).await.len(), 0);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn changes_no_project_of_another_workspace(pool: PgPool) {
    let (projects, _, _, payments) = acme(&pool).await;
    let (globex, _) = workspace(&pool, "globex").await;

    let renamed = projects.rename(globex, payments, "Mine").await;
    let deleted = projects.delete(globex, payments).await;

    assert!(matches!(renamed, Err(ProjectError::UnknownProject)));
    assert!(matches!(deleted, Ok(false)));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn shows_a_detached_repository_where_it_was(pool: PgPool) {
    let (projects, acme, _, payments) = acme(&pool).await;
    let only = [payments].into();
    projects.assign(acme, &shop(), &only).await.unwrap();
    let repositories = Repositories::new(pool.clone());
    let now = Timestamp::now();
    repositories.detach(acme, &shop(), now).await.unwrap();

    let listed = projects.list(acme).await.unwrap();

    assert_eq!(listed[1].repositories, [(shop(), false)].into());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn puts_a_repository_attached_again_in_the_default_project_alone(pool: PgPool) {
    let (projects, acme, _, payments) = acme(&pool).await;
    let only = [payments].into();
    projects.assign(acme, &shop(), &only).await.unwrap();
    let repositories = Repositories::new(pool.clone());
    let now = Timestamp::now();
    repositories.detach(acme, &shop(), now).await.unwrap();

    attach(&pool, acme, &shop(), Usage::Managed, now).await;

    assert_eq!(holding(&projects, acme, &shop()).await, ["acme"]);
}
