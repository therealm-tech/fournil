use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;

use super::*;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";
const OTHER_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$b3RoZXJzYWx0$b3RoZXJoYXNob3RoZXJoYXNob3RoZXJoYXNob3RoZXI";

fn now() -> Timestamp {
    "2026-12-19T10:00:00Z".parse().unwrap()
}

fn digest(byte: u8) -> Digest {
    [byte; 32]
}

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

async fn root(accounts: &Accounts) -> User {
    accounts
        .user_by_email("root@fournil.example")
        .await
        .unwrap()
        .unwrap()
}

async fn invited(accounts: &Accounts, email: &str) -> User {
    let admin = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;
    let byte = u8::try_from(email.len()).unwrap();
    accounts
        .create_invitation(
            &digest(byte),
            admin.id,
            now() + SignedDuration::from_hours(1),
        )
        .await
        .unwrap();
    accounts
        .accept_invitation(&digest(byte), email, HASH, now())
        .await
        .unwrap()
}

#[sqlx::test]
async fn creates_the_super_admin_with_its_password(pool: PgPool) {
    let accounts = Accounts::new(pool);

    let admin = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;

    assert_eq!(admin.instance_role, Some(InstanceRole::SuperAdmin));
    assert_eq!(admin.password_hash.as_deref(), Some(HASH));
    assert!(admin.active);
}

#[sqlx::test]
async fn replacing_the_super_admins_password_drops_its_sessions(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let before = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;

    let after = accounts
        .make_super_admin("root@fournil.example", OTHER_HASH, true)
        .await
        .unwrap()
        .user;

    assert_eq!(after.id, before.id);
    assert_eq!(after.password_hash.as_deref(), Some(OTHER_HASH));
    assert_eq!(after.session_epoch, before.session_epoch + 1);
}

#[sqlx::test]
async fn keeps_the_super_admins_password_and_sessions_when_told_to(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let before = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;

    let after = accounts
        .make_super_admin("ROOT@fournil.example", OTHER_HASH, false)
        .await
        .unwrap()
        .user;

    assert_eq!(after.password_hash.as_deref(), Some(HASH));
    assert_eq!(after.session_epoch, before.session_epoch);
}

#[sqlx::test]
async fn moves_the_super_admin_role_to_the_configured_email(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let old = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;

    let new = accounts
        .make_super_admin("ops@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;

    assert_eq!(new.instance_role, Some(InstanceRole::SuperAdmin));
    let old = accounts.user(old.id).await.unwrap().unwrap();
    assert_eq!(old.instance_role, None);
}

#[sqlx::test]
async fn an_invitation_creates_one_account_only(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;

    let again = accounts
        .accept_invitation(&digest(16), "grace@acme.example", HASH, now())
        .await;

    assert_eq!(ada.email, "ada@acme.example");
    assert_eq!(ada.instance_role, None);
    assert!(matches!(again, Err(CreateError::InvalidLink)), "{again:?}");
}

#[sqlx::test]
async fn refuses_an_expired_invitation(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let admin = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;
    accounts
        .create_invitation(&digest(1), admin.id, now())
        .await
        .unwrap();

    let accepted = accounts
        .accept_invitation(&digest(1), "ada@acme.example", HASH, now())
        .await;

    assert!(matches!(accepted, Err(CreateError::InvalidLink)));
}

#[sqlx::test]
async fn an_email_taken_whatever_its_case_leaves_the_invitation_usable(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let admin = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;
    accounts
        .create_invitation(&digest(1), admin.id, now() + SignedDuration::from_hours(1))
        .await
        .unwrap();

    let taken = accounts
        .accept_invitation(&digest(1), "Root@Fournil.example", HASH, now())
        .await;
    let accepted = accounts
        .accept_invitation(&digest(1), "ada@acme.example", HASH, now())
        .await;

    assert!(matches!(taken, Err(CreateError::EmailTaken)), "{taken:?}");
    assert!(accepted.is_ok(), "{accepted:?}");
}

#[sqlx::test]
async fn lists_only_the_pending_invitations(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let admin = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;
    let later = now() + SignedDuration::from_hours(1);
    let pending = accounts
        .create_invitation(&digest(1), admin.id, later)
        .await
        .unwrap();
    accounts
        .create_invitation(&digest(2), admin.id, later)
        .await
        .unwrap();
    accounts
        .create_invitation(&digest(3), admin.id, now())
        .await
        .unwrap();
    accounts
        .accept_invitation(&digest(2), "ada@acme.example", HASH, now())
        .await
        .unwrap();

    let listed = accounts.pending_invitations(now(), WINDOW).await.unwrap();

    assert_eq!(listed.total, 1);
    assert_eq!(listed.items[0].id, pending.id);
}

#[sqlx::test]
async fn a_reset_link_sets_the_password_once_and_drops_the_sessions(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    accounts
        .create_password_reset(
            ada.id,
            &digest(9),
            root(&accounts).await.id,
            now() + SignedDuration::from_hours(1),
        )
        .await
        .unwrap();

    let reset = accounts
        .redeem_password_reset(&digest(9), OTHER_HASH, now())
        .await
        .unwrap();
    let again = accounts
        .redeem_password_reset(&digest(9), HASH, now())
        .await;

    assert_eq!(reset.password_hash.as_deref(), Some(OTHER_HASH));
    assert_eq!(reset.session_epoch, ada.session_epoch + 1);
    assert!(matches!(again, Err(CreateError::InvalidLink)));
}

#[sqlx::test]
async fn a_new_reset_link_voids_the_earlier_one(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let later = now() + SignedDuration::from_hours(1);
    accounts
        .create_password_reset(ada.id, &digest(8), root(&accounts).await.id, later)
        .await
        .unwrap();
    accounts
        .create_password_reset(ada.id, &digest(9), root(&accounts).await.id, later)
        .await
        .unwrap();

    let earlier = accounts
        .redeem_password_reset(&digest(8), OTHER_HASH, now())
        .await;

    assert!(matches!(earlier, Err(CreateError::InvalidLink)));
}

#[sqlx::test]
async fn a_reset_link_of_a_deactivated_account_does_nothing(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    accounts
        .create_password_reset(
            ada.id,
            &digest(9),
            root(&accounts).await.id,
            now() + SignedDuration::from_hours(1),
        )
        .await
        .unwrap();
    accounts.set_active(ada.id, false).await.unwrap();

    let reset = accounts
        .redeem_password_reset(&digest(9), OTHER_HASH, now())
        .await;

    assert!(matches!(reset, Err(CreateError::InvalidLink)));
}

#[sqlx::test]
async fn deactivating_drops_the_sessions_and_reactivating_keeps_them_dropped(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;

    let off = accounts.set_active(ada.id, false).await.unwrap().unwrap();
    let on = accounts.set_active(ada.id, true).await.unwrap().unwrap();

    assert!(!off.active);
    assert_eq!(off.session_epoch, ada.session_epoch + 1);
    assert!(on.active);
    assert_eq!(on.session_epoch, off.session_epoch);
}

#[sqlx::test]
async fn never_deactivates_nor_demotes_the_super_admin(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let root = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user;

    let deactivated = accounts.set_active(root.id, false).await.unwrap();
    let demoted = accounts.set_admin(root.id, false).await.unwrap();

    assert_eq!(deactivated, None);
    assert_eq!(demoted, None);
}

#[sqlx::test]
async fn rehashing_keeps_the_sessions_and_yields_to_a_newer_password(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    accounts.set_password(ada.id, OTHER_HASH).await.unwrap();

    accounts
        .rehash_password(ada.id, HASH, "stale")
        .await
        .unwrap();

    let ada = accounts.user(ada.id).await.unwrap().unwrap();
    assert_eq!(ada.password_hash.as_deref(), Some(OTHER_HASH));
}

#[sqlx::test]
async fn an_identity_links_to_one_account_only(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let grace = invited(&accounts, "grace@acme.example").await;
    accounts
        .link_identity(ada.id, ada.session_epoch, "github", "42", "ada")
        .await
        .unwrap();

    let stolen = accounts
        .link_identity(grace.id, grace.session_epoch, "github", "42", "ada")
        .await;

    assert!(matches!(stolen, Err(CreateError::IdentityTaken)));
    let found = accounts.identity("github", "42").await.unwrap().unwrap();
    assert_eq!(found.user_id, ada.id);
}

#[sqlx::test]
async fn creates_an_account_with_the_identity_it_signs_in_with(pool: PgPool) {
    let accounts = Accounts::new(pool);

    let sam = accounts
        .create_user_with_identity("sam@acme.example", "gitlab", "7", "sam")
        .await
        .unwrap();

    assert_eq!(sam.password_hash, None);
    let identities = accounts.identities_of(sam.id).await.unwrap();
    assert_eq!(identities.len(), 1);
    assert_eq!(identities[0].handle, "sam");
}

#[sqlx::test]
async fn refuses_to_create_an_account_on_an_email_taken(pool: PgPool) {
    let accounts = Accounts::new(pool);
    invited(&accounts, "ada@acme.example").await;

    let created = accounts
        .create_user_with_identity("ADA@acme.example", "gitlab", "7", "ada")
        .await;

    assert!(matches!(created, Err(CreateError::EmailTaken)));
    assert_eq!(accounts.identity("gitlab", "7").await.unwrap(), None);
}

#[sqlx::test]
async fn refuses_to_unlink_the_last_way_to_sign_in(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let sam = accounts
        .create_user_with_identity("sam@acme.example", "gitlab", "7", "sam")
        .await
        .unwrap();
    let identity = accounts.identity("gitlab", "7").await.unwrap().unwrap();

    let unlinked = accounts.unlink_identity(sam.id, identity.id).await;

    assert!(matches!(unlinked, Err(UnlinkError::LastMethod)));
    assert!(accounts.identity("gitlab", "7").await.unwrap().is_some());
}

#[sqlx::test]
async fn unlinks_an_identity_when_a_password_remains(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let identity = accounts
        .link_identity(ada.id, ada.session_epoch, "github", "42", "ada")
        .await
        .unwrap();

    accounts.unlink_identity(ada.id, identity.id).await.unwrap();

    assert_eq!(accounts.identity("github", "42").await.unwrap(), None);
}

#[sqlx::test]
async fn never_unlinks_another_accounts_identity(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let grace = invited(&accounts, "grace@acme.example").await;
    let identity = accounts
        .link_identity(ada.id, ada.session_epoch, "github", "42", "ada")
        .await
        .unwrap();

    accounts
        .unlink_identity(grace.id, identity.id)
        .await
        .unwrap();

    assert!(accounts.identity("github", "42").await.unwrap().is_some());
}

#[sqlx::test]
async fn authenticates_a_token_until_it_expires(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let expires = now() + SignedDuration::from_hours(24);
    let token = accounts
        .create_token(
            ada.id,
            &reading(workspace_of(&accounts, ada.id).await, "ci", expires),
            &digest(5),
            now(),
        )
        .await
        .unwrap()
        .unwrap();

    let found = accounts
        .authenticate_token(&digest(5), now())
        .await
        .unwrap();
    let expired = accounts
        .authenticate_token(&digest(5), expires)
        .await
        .unwrap();

    let found = found.unwrap();
    assert_eq!(
        (found.token_id, found.expires_at, found.user.id),
        (token.id, expires, ada.id)
    );
    assert_eq!(expired, None);
}

#[sqlx::test]
async fn records_when_a_token_was_last_used(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    accounts
        .create_token(
            ada.id,
            &reading(
                workspace_of(&accounts, ada.id).await,
                "ci",
                now() + SignedDuration::from_hours(24),
            ),
            &digest(5),
            now(),
        )
        .await
        .unwrap()
        .unwrap();

    accounts
        .authenticate_token(&digest(5), now())
        .await
        .unwrap();

    let listed = accounts.tokens_of(ada.id, now(), WINDOW).await.unwrap();
    assert_eq!(listed.items[0].last_used_at, Some(now()));
}

#[sqlx::test]
async fn refuses_the_token_of_a_deactivated_account(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    accounts
        .create_token(
            ada.id,
            &reading(
                workspace_of(&accounts, ada.id).await,
                "ci",
                now() + SignedDuration::from_hours(24),
            ),
            &digest(5),
            now(),
        )
        .await
        .unwrap()
        .unwrap();
    accounts.set_active(ada.id, false).await.unwrap();

    let found = accounts
        .authenticate_token(&digest(5), now())
        .await
        .unwrap();

    assert_eq!(found, None);
}

#[sqlx::test]
async fn lists_and_revokes_only_its_owners_tokens(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let grace = invited(&accounts, "grace@acme.example").await;
    let later = now() + SignedDuration::from_hours(24);
    let token = accounts
        .create_token(
            ada.id,
            &reading(workspace_of(&accounts, ada.id).await, "ci", later),
            &digest(5),
            now(),
        )
        .await
        .unwrap()
        .unwrap();
    accounts
        .create_token(
            grace.id,
            &reading(workspace_of(&accounts, grace.id).await, "laptop", later),
            &digest(6),
            now(),
        )
        .await
        .unwrap()
        .unwrap();

    accounts.delete_token(grace.id, token.id).await.unwrap();
    let kept = accounts.tokens_of(ada.id, now(), WINDOW).await.unwrap();
    accounts.delete_token(ada.id, token.id).await.unwrap();
    let revoked = accounts
        .authenticate_token(&digest(5), now())
        .await
        .unwrap();

    assert_eq!(kept.total, 1);
    assert_eq!(kept.items[0].name, "ci");
    assert_eq!(revoked, None);
}

async fn reset_link(accounts: &Accounts, user: &User, creator: &User, byte: u8) {
    accounts
        .create_password_reset(
            user.id,
            &digest(byte),
            creator.id,
            now() + SignedDuration::from_hours(1),
        )
        .await
        .unwrap();
}

#[sqlx::test]
async fn refuses_a_reset_link_whose_creator_is_no_longer_an_admin(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let grace = invited(&accounts, "grace@acme.example").await;
    accounts.set_admin(grace.id, true).await.unwrap();
    reset_link(&accounts, &ada, &grace, 9).await;
    accounts.set_admin(grace.id, false).await.unwrap();

    let pending = accounts.reset_pending(&digest(9), now()).await.unwrap();
    let redeemed = accounts
        .redeem_password_reset(&digest(9), OTHER_HASH, now())
        .await;

    assert!(!pending);
    assert!(matches!(redeemed, Err(CreateError::InvalidLink)));
}

#[sqlx::test]
async fn refuses_an_invitation_whose_creator_is_deactivated(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let grace = invited(&accounts, "grace@acme.example").await;
    accounts.set_admin(grace.id, true).await.unwrap();
    accounts
        .create_invitation(&digest(7), grace.id, now() + SignedDuration::from_hours(1))
        .await
        .unwrap();
    accounts.set_active(grace.id, false).await.unwrap();

    let pending = accounts
        .invitation_pending(&digest(7), now())
        .await
        .unwrap();
    let accepted = accounts
        .accept_invitation(&digest(7), "eve@acme.example", HASH, now())
        .await;

    assert!(!pending);
    assert!(matches!(accepted, Err(CreateError::InvalidLink)));
}

#[sqlx::test]
async fn says_a_link_is_pending_until_it_is_used(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    reset_link(&accounts, &ada, &root(&accounts).await, 9).await;

    let before = accounts.reset_pending(&digest(9), now()).await.unwrap();
    accounts
        .redeem_password_reset(&digest(9), OTHER_HASH, now())
        .await
        .unwrap();
    let after = accounts.reset_pending(&digest(9), now()).await.unwrap();

    assert!(before);
    assert!(!after);
}

#[sqlx::test]
async fn a_password_change_voids_the_pending_reset_links(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    reset_link(&accounts, &ada, &root(&accounts).await, 9).await;

    accounts.set_password(ada.id, OTHER_HASH).await.unwrap();
    let redeemed = accounts
        .redeem_password_reset(&digest(9), HASH, now())
        .await;

    assert!(matches!(redeemed, Err(CreateError::InvalidLink)));
}

#[sqlx::test]
async fn never_resets_the_super_admins_password(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let grace = invited(&accounts, "grace@acme.example").await;
    let root = root(&accounts).await;
    accounts.set_admin(grace.id, true).await.unwrap();
    reset_link(&accounts, &root, &grace, 9).await;

    let redeemed = accounts
        .redeem_password_reset(&digest(9), OTHER_HASH, now())
        .await;
    let changed = accounts.set_password(root.id, OTHER_HASH).await.unwrap();

    assert!(matches!(redeemed, Err(CreateError::InvalidLink)));
    assert!(changed.is_none());
}

#[sqlx::test]
async fn a_reset_takes_the_tokens_and_identities_away(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    accounts
        .link_identity(ada.id, ada.session_epoch, "github", "42", "ada")
        .await
        .unwrap();
    accounts
        .create_token(
            ada.id,
            &reading(
                workspace_of(&accounts, ada.id).await,
                "ci",
                now() + SignedDuration::from_hours(1),
            ),
            &digest(3),
            now(),
        )
        .await
        .unwrap()
        .unwrap();
    reset_link(&accounts, &ada, &root(&accounts).await, 9).await;

    accounts
        .redeem_password_reset(&digest(9), OTHER_HASH, now())
        .await
        .unwrap();

    assert_eq!(accounts.identities_of(ada.id).await.unwrap(), Vec::new());
    assert!(
        accounts
            .authenticate_token(&digest(3), now())
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test]
async fn strips_an_account_that_becomes_the_super_admin(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let squatter = invited(&accounts, "ops@fournil.example").await;
    accounts
        .link_identity(
            squatter.id,
            squatter.session_epoch,
            "github",
            "42",
            "squatter",
        )
        .await
        .unwrap();
    accounts
        .create_token(
            squatter.id,
            &reading(
                workspace_of(&accounts, squatter.id).await,
                "ci",
                now() + SignedDuration::from_hours(1),
            ),
            &digest(3),
            now(),
        )
        .await
        .unwrap()
        .unwrap();
    reset_link(&accounts, &squatter, &root(&accounts).await, 9).await;

    let written = accounts
        .make_super_admin("ops@fournil.example", OTHER_HASH, false)
        .await
        .unwrap();

    assert!(written.took_over);
    assert_eq!(written.user.id, squatter.id);
    assert_eq!(written.user.password_hash.as_deref(), Some(OTHER_HASH));
    assert!(written.user.session_epoch > squatter.session_epoch);
    assert_eq!(
        accounts.identities_of(squatter.id).await.unwrap(),
        Vec::new()
    );
    assert!(
        accounts
            .authenticate_token(&digest(3), now())
            .await
            .unwrap()
            .is_none()
    );
    assert!(!accounts.reset_pending(&digest(9), now()).await.unwrap());
}

#[sqlx::test]
async fn keeps_the_super_admin_untouched_when_it_is_written_again(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let root = root_written(&accounts).await;

    let again = accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap();

    assert!(!again.took_over);
    assert_eq!(again.user.session_epoch, root.session_epoch);
}

async fn root_written(accounts: &Accounts) -> User {
    accounts
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user
}

#[sqlx::test]
async fn finds_an_email_whatever_its_ascii_case_only(pool: PgPool) {
    let accounts = Accounts::new(pool);
    invited(&accounts, "kim@acme.example").await;

    let upper = accounts.user_by_email("KIM@acme.example").await.unwrap();
    let dotted = accounts
        .user_by_email("k\u{130}m@acme.example")
        .await
        .unwrap();

    assert!(upper.is_some());
    assert!(dotted.is_none());
}

#[sqlx::test]
async fn keeps_a_sign_in_method_when_two_unlinks_race(pool: PgPool) {
    let accounts = Accounts::new(pool);
    for round in 0..10_u8 {
        let sam = accounts
            .create_user_with_identity(
                &format!("sam{round}@acme.example"),
                "gitlab",
                &format!("{round}"),
                "sam",
            )
            .await
            .unwrap();
        let second = accounts
            .link_identity(
                sam.id,
                sam.session_epoch,
                "github",
                &format!("{round}"),
                "sam",
            )
            .await
            .unwrap();
        let first = accounts.identities_of(sam.id).await.unwrap()[0].id;

        let _ = tokio::join!(
            accounts.unlink_identity(sam.id, first),
            accounts.unlink_identity(sam.id, second.id),
        );

        assert_eq!(accounts.identities_of(sam.id).await.unwrap().len(), 1);
    }
}

#[sqlx::test]
async fn refuses_a_reset_link_once_its_creator_changed_password(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let grace = invited(&accounts, "grace@acme.example").await;
    let grace = accounts.set_admin(grace.id, true).await.unwrap().unwrap();
    reset_link(&accounts, &ada, &grace, 9).await;
    accounts
        .create_invitation(&digest(7), grace.id, now() + SignedDuration::from_hours(1))
        .await
        .unwrap();

    accounts.set_password(grace.id, OTHER_HASH).await.unwrap();

    assert!(!accounts.reset_pending(&digest(9), now()).await.unwrap());
    assert!(
        !accounts
            .invitation_pending(&digest(7), now())
            .await
            .unwrap()
    );
}

#[sqlx::test]
async fn refuses_to_link_an_identity_to_an_account_whose_sessions_dropped(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    accounts.set_password(ada.id, OTHER_HASH).await.unwrap();

    let linked = accounts
        .link_identity(ada.id, ada.session_epoch, "github", "42", "ada")
        .await;

    assert!(matches!(linked, Err(CreateError::AccountChanged)));
}

/// A workspace of the account's own, for its tokens.
async fn workspace_of(accounts: &Accounts, user: Uuid) -> Uuid {
    accounts
        .workspaces()
        .create(&user.simple().to_string(), "Mine", user, &[])
        .await
        .unwrap()
        .id
}

#[sqlx::test]
async fn creates_no_token_for_a_workspace_the_account_is_not_in(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let grace = invited(&accounts, "grace@acme.example").await;
    let theirs = workspace_of(&accounts, grace.id).await;

    let token = accounts
        .create_token(
            ada.id,
            &reading(theirs, "ci", now() + SignedDuration::from_hours(1)),
            &digest(5),
            now(),
        )
        .await
        .unwrap();

    assert_eq!(token, None);
}

#[sqlx::test]
async fn writes_one_super_admin_when_replicas_start_at_once(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let starting: Vec<_> = (0..8)
        .map(|_| {
            let accounts = accounts.clone();
            tokio::spawn(async move {
                accounts
                    .make_super_admin("root@acme.example", "a hash", true)
                    .await
            })
        })
        .collect();

    let mut written = std::collections::BTreeSet::new();
    for start in starting {
        written.insert(start.await.unwrap().unwrap().user.id);
    }

    assert_eq!(written.len(), 1);
}

#[sqlx::test]
async fn forgets_a_revoked_session_only_well_after_its_cookie_expired(pool: PgPool) {
    let accounts = Accounts::new(pool.clone());
    let ago = |minutes| Timestamp::now() - jiff::SignedDuration::from_mins(minutes);
    accounts.revoke_session("long gone", ago(61)).await.unwrap();
    accounts.revoke_session("just gone", ago(10)).await.unwrap();

    accounts.revoke_session("live", ago(-60)).await.unwrap();

    let kept: Vec<String> =
        sqlx::query_scalar("SELECT session_id FROM revoked_sessions ORDER BY session_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(kept, ["just gone", "live"]);
}

/// A token to create that only reads.
fn reading(workspace_id: Uuid, name: &str, expires_at: Timestamp) -> NewToken<'_> {
    NewToken {
        workspace_id,
        name,
        creates_tickets: false,
        expires_at,
    }
}

#[sqlx::test]
async fn keeps_whether_a_token_creates_tickets(pool: PgPool) {
    let accounts = Accounts::new(pool);
    let ada = invited(&accounts, "ada@acme.example").await;
    let new = NewToken {
        creates_tickets: true,
        ..reading(
            workspace_of(&accounts, ada.id).await,
            "agent",
            now() + SignedDuration::from_hours(1),
        )
    };
    accounts
        .create_token(ada.id, &new, &digest(5), now())
        .await
        .unwrap();

    let found = accounts
        .authenticate_token(&digest(5), now())
        .await
        .unwrap();

    assert!(found.unwrap().creates_tickets);
}
