use std::sync::LazyLock;

use sqlx::PgPool;

use super::*;
use crate::credentials::OpeningKey;
use crate::providers::tests::workspace;
use crate::resealing::Unopened;

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};
const GITLAB: &str = "https://gitlab.example";

static OPENING: LazyLock<OpeningKey> = LazyLock::new(OpeningKey::generate);

fn key() -> &'static SealingKey {
    OPENING.sealing_key()
}

fn keyring() -> Keyring {
    Keyring::new(OPENING.clone(), Vec::new(), None)
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn facts(expires_at: Option<&str>) -> CredentialFacts {
    CredentialFacts {
        account: "project_7_bot".to_owned(),
        scopes: vec!["api".to_owned()],
        expires_at: expires_at.map(at),
    }
}

async fn gitlab(
    connections: &ForgeConnections,
    workspace: Uuid,
    owner: Uuid,
    expires_at: Option<&str>,
) -> Connection {
    connections
        .create(
            key(),
            workspace,
            NewConnection {
                name: "GitLab",
                kind: ConnectionKind::GitlabToken,
                url: GITLAB,
                app: None,
                credential: &Secret::new("glpat-secret"),
                facts: &facts(expires_at),
                checked_at: at("2026-12-20T10:00:00Z"),
                unusable_reason: None,
                created_by: owner,
            },
        )
        .await
        .unwrap()
}

/// Those last checked before `any`, whatever their state.
fn before(any: Timestamp) -> CheckBefore<'static> {
    CheckBefore {
        any,
        awaited: any,
        refused: &[],
    }
}

/// The one connection due, as the hourly check reads it.
async fn read_due(connections: &ForgeConnections) -> Due {
    connections
        .due(before(at("2030-01-01T00:00:00Z")), 1)
        .await
        .unwrap()
        .remove(0)
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_what_the_forge_said_of_a_new_connection(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);

    let created = gitlab(&connections, workspace, owner, Some("2027-01-20T00:00:00Z")).await;

    assert_eq!(
        (
            created.kind,
            created.url.as_str(),
            created.account.as_str(),
            created.scopes.as_slice(),
            created.expires_at,
            created.unusable_reason,
        ),
        (
            ConnectionKind::GitlabToken,
            GITLAB,
            "project_7_bot",
            ["api".to_owned()].as_slice(),
            Some(at("2027-01-20T00:00:00Z")),
            None,
        )
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_the_credential_out_of_the_database_in_clear(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    gitlab(&ForgeConnections::new(pool.clone()), workspace, owner, None).await;

    let found: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM forge_connections WHERE position('secret'::bytea IN ciphertext) > 0",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(found, 0);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn opens_a_due_credential_only_for_the_row_it_was_sealed_for(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool.clone());
    let first = gitlab(&connections, workspace, owner, None).await;
    let second = connections
        .create(
            key(),
            workspace,
            NewConnection {
                name: "Other",
                kind: ConnectionKind::GitlabToken,
                url: GITLAB,
                app: None,
                credential: &Secret::new("glpat-other"),
                facts: &facts(None),
                checked_at: at("2026-12-20T10:00:00Z"),
                unusable_reason: None,
                created_by: owner,
            },
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE forge_connections AS t SET encapsulated_key = s.encapsulated_key, ciphertext = s.ciphertext \
         FROM forge_connections AS s WHERE s.id = $1 AND t.id = $2",
    )
    .bind(first.id)
    .bind(second.id)
    .execute(&pool)
    .await
    .unwrap();

    let due = connections
        .due(before(at("2026-12-21T00:00:00Z")), 10)
        .await
        .unwrap();

    let opened: Vec<_> = due
        .iter()
        .map(|d| d.credential(&keyring()).is_ok())
        .collect();
    assert_eq!(opened, [true, false]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn lists_as_due_only_the_connections_checked_before(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    gitlab(&connections, workspace, owner, None).await;

    let due = connections
        .due(before(at("2026-12-20T10:00:00Z")), 10)
        .await
        .unwrap();

    assert_eq!(due.len(), 0);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn marks_a_refused_connection_unusable_until_the_forge_accepts_it_again(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    let created = gitlab(&connections, workspace, owner, None).await;
    let due = read_due(&connections).await;
    connections
        .record_refusal(
            &due,
            "GitLab refused this token",
            at("2026-12-20T11:00:00Z"),
        )
        .await
        .unwrap();
    let refused = connections.connection(workspace, created.id).await.unwrap();

    connections
        .record_facts(&due, &facts(None), at("2026-12-20T12:00:00Z"))
        .await
        .unwrap();

    let accepted = connections.connection(workspace, created.id).await.unwrap();
    assert_eq!(
        [refused, accepted].map(|c| c.unwrap().unusable_reason),
        [Some("GitLab refused this token".to_owned()), None]
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn owes_the_warnings_again_for_a_replaced_credential(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    let created = gitlab(&connections, workspace, owner, Some("2027-01-01T00:00:00Z")).await;
    connections
        .mark_warned(created.id, at("2027-01-01T00:00:00Z"), 3)
        .await
        .unwrap();

    connections
        .update(
            key(),
            workspace,
            created.id,
            None,
            Some(Replacement {
                credential: &Secret::new("glpat-renewed"),
                facts: &facts(Some("2027-01-02T00:00:00Z")),
                checked_at: at("2026-12-30T00:00:00Z"),
            }),
        )
        .await
        .unwrap();

    let expiring = connections
        .expiring(at("2027-01-05T00:00:00Z"), 3)
        .await
        .unwrap();
    assert_eq!(
        expiring
            .iter()
            .map(|e| (e.workspace_slug.as_str(), e.warned_days))
            .collect::<Vec<_>>(),
        [("acme", None)]
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn lists_as_expiring_no_connection_given_its_last_warning(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    let created = gitlab(&connections, workspace, owner, Some("2027-01-01T00:00:00Z")).await;
    connections
        .mark_warned(created.id, at("2027-01-01T00:00:00Z"), 3)
        .await
        .unwrap();

    let expiring = connections
        .expiring(at("2027-01-05T00:00:00Z"), 3)
        .await
        .unwrap();

    assert_eq!(expiring, []);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_the_warning_given_when_the_forge_states_the_same_expiry(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    let created = gitlab(&connections, workspace, owner, Some("2027-01-01T00:00:00Z")).await;
    connections
        .mark_warned(created.id, at("2027-01-01T00:00:00Z"), 14)
        .await
        .unwrap();
    let due = read_due(&connections).await;

    connections
        .record_facts(
            &due,
            &facts(Some("2027-01-01T00:00:00Z")),
            at("2026-12-20T12:00:00Z"),
        )
        .await
        .unwrap();

    let expiring = connections
        .expiring(at("2027-01-05T00:00:00Z"), 3)
        .await
        .unwrap();
    assert_eq!(expiring[0].warned_days, Some(14));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn ignores_a_refusal_of_a_credential_replaced_since_it_was_read(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    let created = gitlab(&connections, workspace, owner, None).await;
    let due = read_due(&connections).await;
    connections
        .update(
            key(),
            workspace,
            created.id,
            None,
            Some(Replacement {
                credential: &Secret::new("glpat-renewed"),
                facts: &facts(None),
                checked_at: at("2026-12-20T12:30:00Z"),
            }),
        )
        .await
        .unwrap();

    connections
        .record_refusal(
            &due,
            "GitLab refused this token",
            at("2026-12-20T13:00:00Z"),
        )
        .await
        .unwrap();

    let renewed = connections
        .connection(workspace, created.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (renewed.unusable_reason, renewed.checked_at),
        (None, at("2026-12-20T12:30:00Z"))
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_a_second_connection_of_the_same_name(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    gitlab(&connections, workspace, owner, None).await;

    let second = connections
        .create(
            key(),
            workspace,
            NewConnection {
                name: "GitLab",
                kind: ConnectionKind::GithubToken,
                url: domain::connection::GITHUB_URL,
                app: None,
                credential: &Secret::new("github_pat_x"),
                facts: &facts(None),
                checked_at: at("2026-12-20T10:00:00Z"),
                unusable_reason: None,
                created_by: owner,
            },
        )
        .await;

    assert!(
        matches!(second, Err(ConnectionError::NameTaken)),
        "{second:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn shows_a_workspace_none_of_another_s_connections(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let connections = ForgeConnections::new(pool);
    let created = gitlab(&connections, acme, owner, None).await;

    let seen = (
        connections.connections(globex, WINDOW).await.unwrap().total,
        connections.connection(globex, created.id).await.unwrap(),
    );

    assert_eq!(seen, (0, None));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_a_connection_another_workspace_deletes(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let connections = ForgeConnections::new(pool);
    let created = gitlab(&connections, acme, owner, None).await;

    connections
        .delete(globex, created.id, at("2026-12-20T11:00:00Z"))
        .await
        .unwrap();

    assert_eq!(
        connections.connections(acme, WINDOW).await.unwrap().total,
        1
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn seals_again_to_the_current_key_what_a_previous_key_sealed(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    gitlab(&connections, workspace, owner, None).await;
    let current = OpeningKey::generate();
    let rotated = Keyring::new(current.clone(), vec![OPENING.clone()], None);

    let done = connections.reseal(&rotated).await.unwrap();

    let current_only = Keyring::new(current, Vec::new(), None);
    let opened = read_due(&connections).await.credential(&current_only);
    assert_eq!(
        (done.resealed, opened.unwrap().expose()),
        (1, "glpat-secret")
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn reports_a_credential_no_key_of_the_keyring_opens(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    let connection = gitlab(&connections, workspace, owner, None).await;
    let unrelated = Keyring::new(OpeningKey::generate(), Vec::new(), None);

    let done = connections.reseal(&unrelated).await.unwrap();

    assert_eq!(
        done.unopened,
        [Unopened {
            workspace,
            id: connection.id,
            error: CredentialError::NoKey,
        }]
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn gives_the_check_a_github_app_s_id(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);
    connections
        .create(
            key(),
            workspace,
            NewConnection {
                name: "fournil-acme",
                kind: ConnectionKind::GithubApp,
                url: "https://github.com",
                app: Some(7),
                credential: &Secret::new("app-private-key-pem"),
                facts: &facts(None),
                checked_at: at("2026-12-20T10:00:00Z"),
                unusable_reason: None,
                created_by: owner,
            },
        )
        .await
        .unwrap();

    let due = read_due(&connections).await;

    assert_eq!((due.kind, due.app), (ConnectionKind::GithubApp, Some(7)));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_a_github_app_without_its_id(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let connections = ForgeConnections::new(pool);

    let created = connections
        .create(
            key(),
            workspace,
            NewConnection {
                name: "fournil-acme",
                kind: ConnectionKind::GithubApp,
                url: "https://github.com",
                app: None,
                credential: &Secret::new("app-private-key-pem"),
                facts: &facts(None),
                checked_at: at("2026-12-20T10:00:00Z"),
                unusable_reason: None,
                created_by: owner,
            },
        )
        .await;

    assert!(matches!(created, Err(ConnectionError::Store(_))));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn checks_before_its_turn_a_connection_whose_forge_refused_a_call(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let (labs, other) = crate::providers::tests::workspace(&pool, "labs").await;
    let connections = ForgeConnections::new(pool);
    let refused = gitlab(&connections, workspace, owner, None).await.id;
    gitlab(&connections, labs, other, None).await;
    let before = CheckBefore {
        any: at("2026-12-20T09:00:00Z"),
        awaited: at("2026-12-20T10:00:01Z"),
        refused: &[refused],
    };

    let due = connections.due(before, 10).await.unwrap();

    let due: Vec<_> = due.iter().map(|due| due.id).collect();
    assert_eq!(due, [refused]);
}
