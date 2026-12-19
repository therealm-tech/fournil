use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::auth::tests::{Browser, Instance};

mod isolation;
mod updates;

pub(crate) const SHOP: &str = "github%3Aacme%2Fshop";

/// `browser`'s workspace `slug`, which it owns.
pub(crate) async fn workspace(ui: &Instance, browser: &mut Browser, slug: &str) {
    let answer = browser
        .send(
            ui,
            Method::POST,
            "/api/v1/workspaces",
            Some(json!({"slug": slug, "name": "Acme"})),
        )
        .await;
    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
}

/// Makes `slug` hold the repository of the percent-encoded id `repository`, as `browser`.
async fn attach_as(
    ui: &Instance,
    browser: &mut Browser,
    slug: &str,
    repository: &str,
) -> (StatusCode, Value) {
    let answer = browser
        .send(
            ui,
            Method::PUT,
            &format!("/api/v1/repositories/{repository}/workspace"),
            Some(json!({"workspaceSlug": slug})),
        )
        .await;
    (answer.status, answer.body)
}

/// Makes `slug` hold the repository of the percent-encoded id `repository`, as an instance
/// admin's browser.
pub(crate) async fn attach(ui: &Instance, admin: &mut Browser, slug: &str, repository: &str) {
    let (status, body) = attach_as(ui, admin, slug, repository).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body:?}");
}

/// Ends the hold of `slug` on the repository of the percent-encoded id `repository`.
async fn detach(ui: &Instance, admin: &mut Browser, slug: &str, repository: &str) {
    let answer = admin
        .send(
            ui,
            Method::DELETE,
            &format!("/api/v1/workspaces/{slug}/repositories/{repository}"),
            None,
        )
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{:?}", answer.body);
}

/// The secret of a link that makes someone a `role` of `slug`.
pub(crate) async fn invitation(
    ui: &Instance,
    admin: &mut Browser,
    slug: &str,
    role: &str,
) -> String {
    let answer = admin
        .send(
            ui,
            Method::POST,
            &format!("/api/v1/workspaces/{slug}/invitations"),
            Some(json!({"email": "bob@acme.example", "role": role})),
        )
        .await;
    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    let url = answer.body["url"].as_str().unwrap();
    url.split_once('#').unwrap().1.to_owned()
}

pub(crate) async fn join(
    ui: &Instance,
    browser: &mut Browser,
    secret: &str,
) -> (StatusCode, Value) {
    let answer = browser
        .send(
            ui,
            Method::POST,
            "/api/v1/memberships",
            Some(json!({"invitation": secret})),
        )
        .await;
    (answer.status, answer.body)
}

/// An owner's browser in `acme`, and an account that joined it as a `role`.
pub(crate) async fn team(ui: &Instance, role: &str) -> (Browser, uuid::Uuid, Browser) {
    let mut owner = ui.root().await;
    workspace(ui, &mut owner, "acme").await;
    let (id, mut member) = ui.account("bob@acme.example").await;
    let secret = invitation(ui, &mut owner, "acme", role).await;
    let (status, body) = join(ui, &mut member, &secret).await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    (owner, id, member)
}

async fn get(ui: &Instance, browser: &mut Browser, uri: &str) -> StatusCode {
    browser.send(ui, Method::GET, uri, None).await.status
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn makes_the_creator_owner_of_a_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = ui.root().await;
    workspace(&ui, &mut browser, "acme").await;

    let answer = browser
        .send(&ui, Method::GET, "/api/v1/workspaces", None)
        .await;

    assert_eq!(answer.body[0]["slug"], "acme");
    assert_eq!(answer.body[0]["role"], "owner");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_slug_another_workspace_has(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = ui.root().await;
    workspace(&ui, &mut browser, "acme").await;

    let answer = browser
        .send(
            &ui,
            Method::POST,
            "/api/v1/workspaces",
            Some(json!({"slug": "acme", "name": "Other"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "slug-taken");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn creates_no_workspace_for_an_api_token(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = ui.root().await;
    let mut script = Browser::script(&ui.token(&mut browser).await);

    let answer = script
        .send(
            &ui,
            Method::POST,
            "/api/v1/workspaces",
            Some(json!({"slug": "acme", "name": "Acme"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_a_stranger_as_if_the_workspace_did_not_exist(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let (_, mut stranger) = ui.account("eve@acme.example").await;

    let status = get(&ui, &mut stranger, "/api/v1/workspaces/acme/tickets").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn redirects_an_earlier_slug_to_the_current_one(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    owner
        .send(
            &ui,
            Method::PUT,
            "/api/v1/workspaces/acme",
            Some(json!({"slug": "acme-corp", "name": "Acme Corp"})),
        )
        .await;

    let answer = owner
        .send(
            &ui,
            Method::GET,
            "/api/v1/workspaces/acme/tickets?state=queued",
            None,
        )
        .await;

    assert_eq!(answer.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(
        answer.headers["location"],
        "/api/v1/workspaces/acme-corp/tickets?state=queued"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hides_an_earlier_slug_from_a_stranger(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    owner
        .send(
            &ui,
            Method::PUT,
            "/api/v1/workspaces/acme",
            Some(json!({"slug": "acme-corp", "name": "Acme Corp"})),
        )
        .await;
    let (_, mut stranger) = ui.account("eve@acme.example").await;

    let status = get(&ui, &mut stranger, "/api/v1/workspaces/acme").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_no_member_rename_the_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, _, mut member) = team(&ui, "member").await;

    let answer = member
        .send(
            &ui,
            Method::PUT,
            "/api/v1/workspaces/acme",
            Some(json!({"slug": "mine", "name": "Mine"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_no_admin_delete_the_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, _, mut admin) = team(&ui, "admin").await;

    let answer = admin
        .send(&ui, Method::DELETE, "/api/v1/workspaces/acme", None)
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn deletes_a_workspace_for_its_owner(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    owner
        .send(&ui, Method::DELETE, "/api/v1/workspaces/acme", None)
        .await;

    let status = get(&ui, &mut owner, "/api/v1/workspaces/acme").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_the_slug_of_a_deleted_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    owner
        .send(&ui, Method::DELETE, "/api/v1/workspaces/acme", None)
        .await;

    let answer = owner
        .send(
            &ui,
            Method::POST,
            "/api/v1/workspaces",
            Some(json!({"slug": "acme", "name": "Not Acme"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "slug-taken");
}

async fn preview(ui: &Instance, secret: &str) -> (StatusCode, Value) {
    let answer = Browser::default()
        .send(
            ui,
            Method::POST,
            "/api/v1/membership-previews",
            Some(json!({"invitation": secret})),
        )
        .await;
    (answer.status, answer.body)
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn shows_whoever_holds_an_invitation_its_workspace_and_role(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let secret = invitation(&ui, &mut owner, "acme", "viewer").await;

    let (status, body) = preview(&ui, &secret).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"workspaceName": "Acme", "role": "viewer"}));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_an_invitation_usable_once_previewed(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let secret = invitation(&ui, &mut owner, "acme", "member").await;
    preview(&ui, &secret).await;
    let (_, mut bob) = ui.account("bob@acme.example").await;

    let (status, _) = join(&ui, &mut bob, &secret).await;

    assert_eq!(status, StatusCode::CREATED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn previews_no_invitation_used_already(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, _) = team(&ui, "member").await;
    let secret = invitation(&ui, &mut owner, "acme", "member").await;
    let (_, mut eve) = ui.account("eve@acme.example").await;
    join(&ui, &mut eve, &secret).await;

    let (status, body) = preview(&ui, &secret).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["type"], "invalid-link");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn joins_with_the_role_of_the_invitation(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, _, mut viewer) = team(&ui, "viewer").await;

    let answer = viewer
        .send(&ui, Method::GET, "/api/v1/workspaces/acme", None)
        .await;

    assert_eq!(answer.body["role"], "viewer");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_an_invitation_used_already(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let secret = invitation(&ui, &mut owner, "acme", "member").await;
    let (_, mut first) = ui.account("bob@acme.example").await;
    join(&ui, &mut first, &secret).await;
    let (_, mut second) = ui.account("eve@acme.example").await;

    let (status, body) = join(&ui, &mut second, &secret).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["type"], "invalid-link");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_no_admin_invite_an_admin(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, _, mut admin) = team(&ui, "admin").await;

    let answer = admin
        .send(
            &ui,
            Method::POST,
            "/api/v1/workspaces/acme/invitations",
            Some(json!({"email": "eve@acme.example", "role": "admin"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_no_admin_remove_an_owner(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (owner, _, mut admin) = team(&ui, "admin").await;
    let owner_id = owner_id(&ui, &mut admin).await;
    drop(owner);

    let answer = admin
        .send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/workspaces/acme/members/{owner_id}"),
            None,
        )
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

/// The id of the account `admin` sees as owner.
async fn owner_id(ui: &Instance, admin: &mut Browser) -> String {
    let members = admin
        .send(ui, Method::GET, "/api/v1/workspaces/acme/members", None)
        .await;
    members.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "owner")
        .unwrap()["userId"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_last_owner(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, _) = team(&ui, "member").await;
    let owner_id = owner_id(&ui, &mut owner).await;

    let answer = owner
        .send(
            &ui,
            Method::PUT,
            &format!("/api/v1/workspaces/acme/members/{owner_id}"),
            Some(json!({"role": "member"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "last-owner");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_a_member_leave(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, id, mut member) = team(&ui, "member").await;
    member
        .send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/workspaces/acme/members/{id}"),
            None,
        )
        .await;

    let status = get(&ui, &mut member, "/api/v1/workspaces/acme").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn revokes_the_api_tokens_of_a_removed_member(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, id, mut member) = team(&ui, "member").await;
    let mut script = Browser::script(&ui.token(&mut member).await);
    owner
        .send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/workspaces/acme/members/{id}"),
            None,
        )
        .await;

    let status = get(&ui, &mut script, "/api/v1/workspaces/acme/tickets").await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_no_repository_before_one_is_attached(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let answer = owner
        .send(
            &ui,
            Method::GET,
            "/api/v1/workspaces/acme/repositories",
            None,
        )
        .await;

    assert_eq!(answer.body["total"], 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_a_repository_once_attached(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    attach(&ui, &mut owner, "acme", SHOP).await;

    let answer = owner
        .send(
            &ui,
            Method::GET,
            "/api/v1/workspaces/acme/repositories",
            None,
        )
        .await;

    assert_eq!(answer.body["items"][0]["id"], "github:acme/shop");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_repository_another_workspace_holds(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    workspace(&ui, &mut owner, "globex").await;
    attach(&ui, &mut owner, "globex", SHOP).await;

    let (status, body) = attach_as(&ui, &mut owner, "acme", SHOP).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["type"], "held-elsewhere");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn shows_an_instance_admin_the_workspace_holding_each_repository(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut admin = ui.root().await;
    workspace(&ui, &mut admin, "globex").await;
    attach(&ui, &mut admin, "globex", SHOP).await;

    let answer = admin
        .send(&ui, Method::GET, "/api/v1/repositories", None)
        .await;

    let shop = answer.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "github:acme/shop")
        .unwrap()
        .clone();
    assert_eq!(shop["workspace"]["slug"], "globex", "{shop}");
    assert_eq!(shop["url"], "https://github.com/acme/shop");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_the_instance_repositories_to_a_plain_account(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut bob) = ui.account("bob@acme.example").await;

    let answer = bob
        .send(&ui, Method::GET, "/api/v1/repositories", None)
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_attaching_to_a_workspace_owner_who_is_no_instance_admin(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut bob) = ui.account("bob@acme.example").await;
    workspace(&ui, &mut bob, "bobs").await;

    let (status, _) = attach_as(&ui, &mut bob, "bobs", SHOP).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_an_instance_admin_attach_to_a_workspace_it_is_no_member_of(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut bob) = ui.account("bob@acme.example").await;
    workspace(&ui, &mut bob, "bobs").await;
    let mut admin = ui.root().await;
    attach(&ui, &mut admin, "bobs", SHOP).await;

    let answer = bob
        .send(
            &ui,
            Method::GET,
            "/api/v1/workspaces/bobs/repositories",
            None,
        )
        .await;

    assert_eq!(answer.body["items"][0]["id"], "github:acme/shop");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_a_workspace_admin_detach_a_repository(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, mut admin) = team(&ui, "admin").await;
    attach(&ui, &mut owner, "acme", SHOP).await;

    let answer = admin
        .send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/workspaces/acme/repositories/{SHOP}"),
            None,
        )
        .await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_404_to_attaching_to_no_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut admin = ui.root().await;

    let (status, _) = attach_as(&ui, &mut admin, "nowhere", SHOP).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_a_member_already_with_their_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, mut member) = team(&ui, "member").await;
    let secret = invitation(&ui, &mut owner, "acme", "admin").await;

    let (status, body) = join(&ui, &mut member, &secret).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["slug"], "acme");
    assert_eq!(body["role"], "member");
}

/// An owner of `acme` and `globex`, and a token of theirs for `acme`.
async fn token_for_acme(ui: &Instance) -> Browser {
    let mut owner = ui.root().await;
    workspace(ui, &mut owner, "acme").await;
    workspace(ui, &mut owner, "globex").await;
    let acme = owner
        .send(ui, Method::GET, "/api/v1/workspaces/acme", None)
        .await
        .body;
    Browser::script(&ui.token_for(&mut owner, &acme["id"]).await)
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_with_a_token_its_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut script = token_for_acme(&ui).await;

    let status = get(&ui, &mut script, "/api/v1/workspaces/acme/tickets").await;

    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_with_a_token_no_other_workspace_of_its_owner(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut script = token_for_acme(&ui).await;

    let status = get(&ui, &mut script, "/api/v1/workspaces/globex/tickets").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_to_a_token_its_workspace_alone(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut script = token_for_acme(&ui).await;

    let answer = script
        .send(&ui, Method::GET, "/api/v1/workspaces", None)
        .await;

    let slugs: Vec<_> = answer
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["slug"].clone())
        .collect();
    assert_eq!(slugs, [json!("acme")]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn makes_no_token_for_a_workspace_of_someone_else(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let acme = owner
        .send(&ui, Method::GET, "/api/v1/workspaces/acme", None)
        .await
        .body;
    let (_, mut stranger) = ui.account("eve@acme.example").await;

    let answer = stranger
        .send(
            &ui,
            Method::POST,
            "/api/v1/tokens",
            Some(json!({"name": "ci", "expiresInDays": 30, "workspaceId": acme["id"]})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_with_a_token_under_its_owners_role_now(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, id, mut member) = team(&ui, "member").await;
    let mut script = Browser::script(&ui.token(&mut member).await);
    owner
        .send(
            &ui,
            Method::PUT,
            &format!("/api/v1/workspaces/acme/members/{id}"),
            Some(json!({"role": "viewer"})),
        )
        .await;

    let status = get(&ui, &mut script, "/api/v1/workspaces/acme/messages").await;

    assert_eq!(status, StatusCode::FORBIDDEN);
}
