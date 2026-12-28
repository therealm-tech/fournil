use std::sync::LazyLock;

use sqlx::PgPool;

use super::*;
use crate::credentials::OpeningKey;
use crate::providers::tests::workspace;
use crate::resealing::Unopened;

const URL: &str = "https://hooks.slack.com/services/T0/B0/s3cr3t";

static OPENING: LazyLock<OpeningKey> = LazyLock::new(OpeningKey::generate);

fn keyring() -> Keyring {
    Keyring::new(OPENING.clone(), Vec::new(), None)
}

async fn slack(
    webhooks: &Webhooks,
    workspace: Uuid,
    owner: Uuid,
    name: &str,
) -> Result<Webhook, WebhookError> {
    let new = NewWebhook {
        name,
        kind: ChatKind::Slack,
        url: &Secret::new(URL),
        created_by: owner,
    };
    webhooks.create(OPENING.sealing_key(), workspace, new).await
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn gives_a_workspace_s_webhooks_to_it_alone(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let webhooks = Webhooks::new(pool);
    let created = slack(&webhooks, acme, owner, "team").await.unwrap();

    let targets = (
        webhooks.targets(acme).await.unwrap(),
        webhooks.targets(globex).await.unwrap(),
    );

    let ids: Vec<Uuid> = targets.0.iter().map(|target| target.id).collect();
    assert_eq!(ids, [created.id]);
    assert_eq!(targets.0[0].url(&keyring()).unwrap().expose(), URL);
    assert!(targets.1.is_empty());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_the_url_out_of_the_database_in_clear(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    slack(&Webhooks::new(pool.clone()), acme, owner, "team")
        .await
        .unwrap();

    let row: String = sqlx::query_scalar(
        "SELECT concat(w::text, encode(w.ciphertext, 'escape')) FROM webhooks AS w",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    assert!(!row.contains("s3cr3t"));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn opens_no_url_moved_to_another_webhook(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let webhooks = Webhooks::new(pool.clone());
    slack(&webhooks, acme, owner, "team").await.unwrap();
    slack(&webhooks, globex, owner, "team").await.unwrap();
    sqlx::query(
        "UPDATE webhooks AS t SET encapsulated_key = s.encapsulated_key, ciphertext = s.ciphertext \
         FROM webhooks AS s WHERE s.workspace_id = $1 AND t.workspace_id = $2",
    )
    .bind(acme)
    .bind(globex)
    .execute(&pool)
    .await
    .unwrap();

    let opened = webhooks.targets(globex).await.unwrap()[0].url(&keyring());

    assert_eq!(opened.err(), Some(CredentialError::Open));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn opens_no_url_whose_kind_changed(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let webhooks = Webhooks::new(pool.clone());
    slack(&webhooks, acme, owner, "team").await.unwrap();
    sqlx::query("UPDATE webhooks SET chat_kind = 'teams'")
        .execute(&pool)
        .await
        .unwrap();

    let opened = webhooks.targets(acme).await.unwrap()[0].url(&keyring());

    assert_eq!(opened.err(), Some(CredentialError::Open));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_one_webhook_too_many(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let webhooks = Webhooks::new(pool);
    for n in 0..MAX_WEBHOOKS {
        slack(&webhooks, acme, owner, &n.to_string()).await.unwrap();
    }

    let refused = slack(&webhooks, acme, owner, "last").await;

    assert!(matches!(refused, Err(WebhookError::TooMany)), "{refused:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn refuses_a_name_the_workspace_uses(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let webhooks = Webhooks::new(pool);
    slack(&webhooks, acme, owner, "team").await.unwrap();

    let refused = slack(&webhooks, acme, owner, "team").await;

    assert!(
        matches!(refused, Err(WebhookError::NameTaken)),
        "{refused:?}"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keeps_the_url_of_a_renamed_webhook(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let webhooks = Webhooks::new(pool);
    let id = slack(&webhooks, acme, owner, "team").await.unwrap().id;

    let renamed = webhooks
        .update(OPENING.sealing_key(), acme, id, Some("ops"), None)
        .await
        .unwrap();

    assert_eq!(renamed.map(|webhook| webhook.name).as_deref(), Some("ops"));
    let target = webhooks.targets(acme).await.unwrap().remove(0);
    assert_eq!(target.url(&keyring()).unwrap().expose(), URL);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn changes_no_webhook_of_another_workspace(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let webhooks = Webhooks::new(pool);
    let id = slack(&webhooks, acme, owner, "team").await.unwrap().id;

    let changed = webhooks
        .update(OPENING.sealing_key(), globex, id, Some("mine"), None)
        .await
        .unwrap();
    webhooks.delete(globex, id).await.unwrap();

    assert_eq!(changed, None);
    let kept = webhooks.webhook(acme, id).await.unwrap();
    assert_eq!(kept.map(|webhook| webhook.name).as_deref(), Some("team"));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn forgets_a_failure_with_the_url_it_was_about(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let webhooks = Webhooks::new(pool);
    let id = slack(&webhooks, acme, owner, "team").await.unwrap().id;
    let target = webhooks.targets(acme).await.unwrap().remove(0);
    webhooks.record(&target, Some("deleted")).await.unwrap();
    let url = Secret::new("https://hooks.slack.com/services/T0/B0/new");
    webhooks
        .update(OPENING.sealing_key(), acme, id, None, Some(&url))
        .await
        .unwrap();

    webhooks.record(&target, Some("deleted")).await.unwrap();

    let webhook = webhooks.webhook(acme, id).await.unwrap().unwrap();
    assert_eq!(webhook.failure, None);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn seals_again_to_the_current_key_what_a_previous_key_sealed(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let webhooks = Webhooks::new(pool);
    slack(&webhooks, acme, owner, "team").await.unwrap();
    let current = OpeningKey::generate();
    let rotated = Keyring::new(current.clone(), vec![OPENING.clone()], None);

    let done = webhooks.reseal(&rotated).await.unwrap();

    let target = webhooks.targets(acme).await.unwrap().remove(0);
    let opened = target.url(&Keyring::new(current, Vec::new(), None));
    assert_eq!((done.resealed, opened.unwrap().expose()), (1, URL));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn reports_a_url_no_key_opens(pool: PgPool) {
    let (workspace, owner) = workspace(&pool, "acme").await;
    let webhooks = Webhooks::new(pool);
    let id = slack(&webhooks, workspace, owner, "team").await.unwrap().id;
    let unrelated = Keyring::new(OpeningKey::generate(), Vec::new(), None);

    let done = webhooks.reseal(&unrelated).await.unwrap();

    let error = CredentialError::NoKey;
    assert_eq!(
        done.unopened,
        [Unopened {
            workspace,
            id,
            error
        }]
    );
}
