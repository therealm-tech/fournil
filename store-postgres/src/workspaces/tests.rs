use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;

use super::*;
use crate::accounts::Accounts;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

fn now() -> Timestamp {
    "2026-12-20T10:00:00Z".parse().unwrap()
}

async fn user(pool: &PgPool, email: &str) -> Uuid {
    let accounts = Accounts::new(pool.clone());
    let admin = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap();
    let digest = [u8::try_from(email.len()).unwrap(); 32];
    accounts
        .create_invitation(
            &digest,
            admin.user.id,
            now() + SignedDuration::from_hours(1),
        )
        .await
        .unwrap();
    accounts
        .accept_invitation(&digest, email, HASH, now())
        .await
        .unwrap()
        .id
}

/// A workspace `acme` owned by a first account, and a second account with `role` in it.
async fn acme_with(pool: &PgPool, role: WorkspaceRole) -> (Workspaces, Workspace, Uuid, Uuid) {
    let workspaces = Workspaces::new(pool.clone());
    let owner = user(pool, "mara@acme.example").await;
    let other = user(pool, "lin@acme.example").await;
    let acme = workspaces.create("acme", "Acme", owner).await.unwrap();
    invite(&workspaces, &acme, owner, role, 7).await;
    workspaces.join(&[7; 32], other, now()).await.unwrap();
    (workspaces, acme, owner, other)
}

async fn invite(
    workspaces: &Workspaces,
    workspace: &Workspace,
    by: Uuid,
    role: WorkspaceRole,
    byte: u8,
) {
    workspaces
        .create_invitation(
            workspace.id,
            &[byte; 32],
            "someone@acme.example",
            role,
            by,
            now() + SignedDuration::from_hours(168),
        )
        .await
        .unwrap();
}

#[sqlx::test]
async fn makes_its_creator_the_owner(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;

    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();

    assert_eq!(
        workspaces.role_of(acme.id, mara).await.unwrap(),
        Some(WorkspaceRole::Owner)
    );
}

#[sqlx::test]
async fn refuses_a_slug_another_workspace_has(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    workspaces.create("acme", "Acme", mara).await.unwrap();

    let second = workspaces.create("acme", "Acme again", mara).await;

    assert!(matches!(second, Err(SlugError::Taken)), "{second:?}");
}

#[sqlx::test]
async fn finds_a_renamed_workspace_by_its_old_slug(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    workspaces
        .rename(acme.id, "acme-corp", "Acme Corp")
        .await
        .unwrap();

    let found = workspaces.by_slug("acme").await.unwrap().unwrap();

    assert_eq!((found.id, found.slug.as_str()), (acme.id, "acme-corp"));
}

#[sqlx::test]
async fn keeps_an_old_slug_from_another_workspace(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    workspaces
        .rename(acme.id, "acme-corp", "Acme Corp")
        .await
        .unwrap();

    let squatter = workspaces.create("acme", "Not Acme", mara).await;

    assert!(matches!(squatter, Err(SlugError::Taken)), "{squatter:?}");
}

#[sqlx::test]
async fn keeps_the_slugs_of_a_deleted_workspace(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    workspaces
        .rename(acme.id, "acme-corp", "Acme Corp")
        .await
        .unwrap();
    workspaces.delete(acme.id, now()).await.unwrap();

    let squatter = workspaces.create("acme", "Not Acme", mara).await;

    assert!(matches!(squatter, Err(SlugError::Taken)), "{squatter:?}");
}

#[sqlx::test]
async fn finds_no_workspace_by_a_slug_of_a_deleted_one(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    workspaces.delete(acme.id, now()).await.unwrap();

    let found = workspaces.by_slug("acme").await.unwrap();

    assert_eq!(found, None);
}

#[sqlx::test]
async fn takes_back_one_of_its_own_old_slugs(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    workspaces
        .rename(acme.id, "acme-corp", "Acme Corp")
        .await
        .unwrap();

    let renamed = workspaces.rename(acme.id, "acme", "Acme").await.unwrap();

    assert_eq!(renamed.unwrap().slug, "acme");
}

#[sqlx::test]
async fn joins_with_the_role_of_the_invitation(pool: PgPool) {
    let (workspaces, acme, _, lin) = acme_with(&pool, WorkspaceRole::Viewer).await;

    let role = workspaces.role_of(acme.id, lin).await.unwrap();

    assert_eq!(role, Some(WorkspaceRole::Viewer));
}

#[sqlx::test]
async fn refuses_an_invitation_used_already(pool: PgPool) {
    let (workspaces, _, _, _) = acme_with(&pool, WorkspaceRole::Member).await;
    let jo = user(&pool, "jo@acme.example").await;

    let joined = workspaces.join(&[7; 32], jo, now()).await;

    assert!(matches!(joined, Err(JoinError::InvalidLink)), "{joined:?}");
}

#[sqlx::test]
async fn leaves_the_link_usable_for_a_member_already(pool: PgPool) {
    let (workspaces, acme, mara, lin) = acme_with(&pool, WorkspaceRole::Member).await;
    invite(&workspaces, &acme, mara, WorkspaceRole::Admin, 8).await;

    let joined = workspaces.join(&[8; 32], lin, now()).await;

    assert!(
        matches!(joined, Err(JoinError::AlreadyMember(ref m)) if m.role == WorkspaceRole::Member),
        "{joined:?}"
    );
    let pending = workspaces
        .invitations(acme.id, now(), WINDOW)
        .await
        .unwrap();
    assert!(
        pending
            .items
            .iter()
            .any(|i| i.role == WorkspaceRole::Admin && i.used_at.is_none())
    );
}

#[sqlx::test]
async fn refuses_an_invitation_whose_creator_no_longer_grants_its_role(pool: PgPool) {
    let (workspaces, acme, mara, lin) = acme_with(&pool, WorkspaceRole::Admin).await;
    invite(&workspaces, &acme, lin, WorkspaceRole::Member, 8).await;
    workspaces
        .set_role(acme.id, mara, lin, WorkspaceRole::Member)
        .await
        .unwrap();
    let jo = user(&pool, "jo@acme.example").await;

    let joined = workspaces.join(&[8; 32], jo, now()).await;

    assert!(matches!(joined, Err(JoinError::InvalidLink)), "{joined:?}");
}

#[sqlx::test]
async fn refuses_to_demote_the_last_owner(pool: PgPool) {
    let (workspaces, acme, mara, _) = acme_with(&pool, WorkspaceRole::Admin).await;

    let demoted = workspaces
        .set_role(acme.id, mara, mara, WorkspaceRole::Admin)
        .await;

    assert!(
        matches!(demoted, Err(MemberError::LastOwner)),
        "{demoted:?}"
    );
}

#[sqlx::test]
async fn refuses_to_let_the_last_owner_leave(pool: PgPool) {
    let (workspaces, acme, mara, _) = acme_with(&pool, WorkspaceRole::Admin).await;

    let left = workspaces.remove_member(acme.id, mara, mara).await;

    assert!(matches!(left, Err(MemberError::LastOwner)), "{left:?}");
}

#[sqlx::test]
async fn lets_an_owner_leave_when_another_stays(pool: PgPool) {
    let (workspaces, acme, mara, lin) = acme_with(&pool, WorkspaceRole::Owner).await;

    workspaces.remove_member(acme.id, mara, mara).await.unwrap();

    let members = workspaces.members(acme.id, WINDOW).await.unwrap();
    assert_eq!(
        members.items.iter().map(|m| m.user_id).collect::<Vec<_>>(),
        [lin]
    );
}

#[sqlx::test]
async fn lists_the_ways_a_member_signs_in(pool: PgPool) {
    let (workspaces, acme, _, _) = acme_with(&pool, WorkspaceRole::Member).await;

    let members = workspaces.members(acme.id, WINDOW).await.unwrap();

    assert_eq!(members.total, 2);
    assert!(
        members
            .items
            .iter()
            .all(|m| m.has_password && m.providers.is_empty())
    );
}

#[sqlx::test]
async fn refuses_a_repository_another_workspace_holds(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    let globex = workspaces.create("globex", "Globex", mara).await.unwrap();
    workspaces
        .attach(acme.id, "github", "acme/shop", now())
        .await
        .unwrap();

    let attached = workspaces
        .attach(globex.id, "github", "acme/shop", now())
        .await;

    assert!(
        matches!(attached, Err(AttachError::HeldElsewhere)),
        "{attached:?}"
    );
}

#[sqlx::test]
async fn keeps_the_stay_of_a_detached_repository(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    workspaces
        .attach(acme.id, "github", "acme/shop", now())
        .await
        .unwrap();
    let later = now() + SignedDuration::from_hours(2);

    workspaces
        .detach(acme.id, "github", "acme/shop", later)
        .await
        .unwrap();

    let held = workspaces.repositories(acme.id).await.unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].detached_at, Some(later));
    assert_eq!(workspaces.holdings().await.unwrap(), []);
}

#[sqlx::test]
async fn dates_a_holding_from_its_latest_attachment(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    workspaces
        .attach(acme.id, "github", "acme/shop", now())
        .await
        .unwrap();
    workspaces
        .detach(
            acme.id,
            "github",
            "acme/shop",
            now() + SignedDuration::from_hours(1),
        )
        .await
        .unwrap();
    let again = now() + SignedDuration::from_hours(2);
    workspaces
        .attach(acme.id, "github", "acme/shop", again)
        .await
        .unwrap();

    let holdings = workspaces.holdings().await.unwrap();

    let since: Vec<_> = holdings.iter().map(|h| h.attached_at).collect();
    assert_eq!(since, [again]);
}

#[sqlx::test]
async fn frees_the_repositories_of_a_deleted_workspace(pool: PgPool) {
    let workspaces = Workspaces::new(pool.clone());
    let mara = user(&pool, "mara@acme.example").await;
    let acme = workspaces.create("acme", "Acme", mara).await.unwrap();
    workspaces
        .attach(acme.id, "github", "acme/shop", now())
        .await
        .unwrap();

    workspaces.delete(acme.id, now()).await.unwrap();

    assert_eq!(workspaces.holdings().await.unwrap(), []);
}

#[test]
fn lets_an_admin_manage_members_and_viewers_only() {
    let managed = [
        WorkspaceRole::Owner,
        WorkspaceRole::Admin,
        WorkspaceRole::Member,
        WorkspaceRole::Viewer,
    ]
    .map(|role| WorkspaceRole::Admin.manages(role));

    assert_eq!(managed, [false, false, true, true]);
}

#[sqlx::test]
async fn revokes_the_api_tokens_of_a_removed_member(pool: PgPool) {
    let (workspaces, acme, _, lin) = acme_with(&pool, WorkspaceRole::Member).await;
    let accounts = Accounts::new(pool.clone());
    accounts
        .create_token(
            lin,
            acme.id,
            "ci",
            &[9; 32],
            now() + SignedDuration::from_hours(1),
            now(),
        )
        .await
        .unwrap()
        .unwrap();

    workspaces.remove_member(acme.id, lin, lin).await.unwrap();

    let bearer = accounts.authenticate_token(&[9; 32], now()).await.unwrap();
    assert_eq!(bearer, None);
}

/// `acme` with an owner, an admin and a third account with `role`.
async fn acme_with_admin(
    pool: &PgPool,
    role: WorkspaceRole,
) -> (Workspaces, Workspace, Uuid, Uuid, Uuid) {
    let (workspaces, acme, mara, lin) = acme_with(pool, WorkspaceRole::Admin).await;
    let jo = user(pool, "jo@acme.example").await;
    invite(&workspaces, &acme, mara, role, 9).await;
    workspaces.join(&[9; 32], jo, now()).await.unwrap();
    (workspaces, acme, mara, lin, jo)
}

#[sqlx::test]
async fn refuses_an_admin_demoting_someone_an_owner_promoted_meanwhile(pool: PgPool) {
    let (workspaces, acme, mara, lin, jo) = acme_with_admin(&pool, WorkspaceRole::Member).await;
    workspaces
        .set_role(acme.id, mara, jo, WorkspaceRole::Owner)
        .await
        .unwrap();

    let demoted = workspaces
        .set_role(acme.id, lin, jo, WorkspaceRole::Viewer)
        .await;

    assert!(
        matches!(demoted, Err(MemberError::Forbidden)),
        "{demoted:?}"
    );
}

#[sqlx::test]
async fn refuses_an_admin_removing_someone_an_owner_promoted_meanwhile(pool: PgPool) {
    let (workspaces, acme, mara, lin, jo) = acme_with_admin(&pool, WorkspaceRole::Member).await;
    workspaces
        .set_role(acme.id, mara, jo, WorkspaceRole::Owner)
        .await
        .unwrap();

    let removed = workspaces.remove_member(acme.id, lin, jo).await;

    assert!(
        matches!(removed, Err(MemberError::Forbidden)),
        "{removed:?}"
    );
}

#[sqlx::test]
async fn refuses_a_change_from_an_admin_demoted_meanwhile(pool: PgPool) {
    let (workspaces, acme, mara, lin, jo) = acme_with_admin(&pool, WorkspaceRole::Member).await;
    workspaces
        .set_role(acme.id, mara, lin, WorkspaceRole::Member)
        .await
        .unwrap();

    let changed = workspaces
        .set_role(acme.id, lin, jo, WorkspaceRole::Viewer)
        .await;

    assert!(
        matches!(changed, Err(MemberError::Forbidden)),
        "{changed:?}"
    );
}

#[sqlx::test]
async fn refuses_an_invitation_from_an_admin_demoted_meanwhile(pool: PgPool) {
    let (workspaces, acme, mara, lin) = acme_with(&pool, WorkspaceRole::Admin).await;
    workspaces
        .set_role(acme.id, mara, lin, WorkspaceRole::Member)
        .await
        .unwrap();

    let invited = workspaces
        .create_invitation(
            acme.id,
            &[8; 32],
            "someone@acme.example",
            WorkspaceRole::Viewer,
            lin,
            now() + SignedDuration::from_hours(168),
        )
        .await;

    assert!(
        matches!(invited, Err(MemberError::Forbidden)),
        "{invited:?}"
    );
}
