use domain::config::SuperAdmin;
use domain::ports::event_log::EventLog as _;
use sqlx::PgPool;
use store_postgres::credentials::{KeyError, OpeningKey};

use super::*;

fn args(listen: &str, public_url: Option<&str>) -> Args {
    Args {
        listen: listen.parse().unwrap(),
        public_url: public_url.map(str::to_owned),
        session_key_file: None,
        allowed_origins: Vec::new(),
        client_ip_header: None,
    }
}

fn catalogue() -> models::MockModelCatalogue {
    let mut catalogue = models::MockModelCatalogue::new();
    catalogue
        .expect_anthropic_models()
        .returning(|| Ok(Vec::new()));
    catalogue
}

fn store(dir: &tempfile::TempDir) -> LocalArtifactStore {
    LocalArtifactStore::new(dir.path().join("artifacts")).unwrap()
}

/// A configuration whose super admin's password sits in `dir`.
fn config(dir: &tempfile::TempDir) -> OperatorConfig {
    let password_file = dir.path().join("admin.password");
    std::fs::write(&password_file, "correct horse battery staple\n").unwrap();
    let mut config = testing::config(dir.path());
    config.auth.super_admin = Some(SuperAdmin {
        email: "root@acme.example".into(),
        password_file,
    });
    config
}

#[test]
fn defaults_the_public_url_to_the_loopback_address() {
    let args = args("127.0.0.1:8080", None);

    let url = args.public_url();

    assert_eq!(url.unwrap(), "http://127.0.0.1:8080");
}

#[test]
fn refuses_no_public_url_on_a_routable_address() {
    let args = args("0.0.0.0:8080", None);

    let url = args.public_url();

    assert!(matches!(url, Err(ServeError::NoPublicUrl(_))));
}

#[test]
fn refuses_a_client_ip_header_that_is_no_header_name() {
    let mut args = args("127.0.0.1:8080", None);
    args.client_ip_header = Some("X Forwarded For".into());

    let header = args.client_ip_header();

    assert!(matches!(header, Err(ServeError::ClientIpHeader(_))));
}

#[test]
fn refuses_an_allowed_origin_that_is_more_than_an_origin() {
    let values = ["https://ui.example/app".to_owned()];

    let origins = allowed_origins(&values);

    assert!(matches!(origins, Err(ServeError::AllowedOrigin(_))));
}

#[test]
fn refuses_a_wildcard_allowed_origin() {
    let values = ["*".to_owned()];

    let origins = allowed_origins(&values);

    assert!(matches!(origins, Err(ServeError::AllowedOrigin(_))));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_session_key_shorter_than_32_bytes(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("session.key");
    std::fs::write(&key, [7; 16]).unwrap();
    let mut args = args("127.0.0.1:0", None);
    args.session_key_file = Some(key);

    let served = serve(
        args,
        config(&dir),
        &catalogue(),
        store(&dir),
        Accounts::new(pool),
        std::future::pending(),
    )
    .await;

    assert!(
        matches!(
            served,
            Err(ServeError::Auth(SiteError::SessionKey {
                source: auth::cookie::KeyError::TooShort(16),
                ..
            }))
        ),
        "{served:?}"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_public_key_file_that_holds_a_private_key(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let (private, public) = (dir.path().join("key.pem"), dir.path().join("key.pub"));
    OpeningKey::generate().write(&private, &public).unwrap();
    let mut config = config(&dir);
    config.model_providers.public_key_file = Some(private);

    let served = serve(
        args("127.0.0.1:0", None),
        config,
        &catalogue(),
        store(&dir),
        Accounts::new(pool),
        std::future::pending(),
    )
    .await;

    assert!(
        matches!(
            served,
            Err(ServeError::CredentialsKey(KeyError::Format { .. }))
        ),
        "{served:?}"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn starts_with_the_public_key_alone(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let (private, public) = (dir.path().join("key.pem"), dir.path().join("key.pub"));
    OpeningKey::generate().write(&private, &public).unwrap();
    std::fs::remove_file(&private).unwrap();
    let mut config = config(&dir);
    config.model_providers.public_key_file = Some(public);
    config.model_providers.private_key_file = Some(private);

    let served = serve(
        args("127.0.0.1:0", None),
        config,
        &catalogue(),
        store(&dir),
        Accounts::new(pool),
        std::future::ready(()),
    )
    .await;

    assert!(served.is_ok(), "{served:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_start_without_a_super_admin(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();

    let served = serve(
        args("127.0.0.1:0", None),
        testing::config(dir.path()),
        &catalogue(),
        store(&dir),
        Accounts::new(pool),
        std::future::pending(),
    )
    .await;

    assert!(
        matches!(served, Err(ServeError::Auth(SiteError::NoSuperAdmin))),
        "{served:?}"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn writes_the_super_admin_then_stops_once_shutdown_completes(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let accounts = Accounts::new(
        store_postgres::testing::as_component(&pool, domain::config::Component::Ui).await,
    );

    let served = serve(
        args("127.0.0.1:0", None),
        config(&dir),
        &catalogue(),
        store(&dir),
        accounts.clone(),
        std::future::ready(()),
    )
    .await;

    assert!(served.is_ok(), "{served:?}");
    let admin = accounts
        .user_by_email("root@acme.example")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        admin.instance_role,
        Some(store_postgres::accounts::InstanceRole::SuperAdmin)
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_a_pass_over_the_forges_once(pool: PgPool) {
    let pass = "2026-12-13T10:00:00Z".parse().unwrap();
    Observations::new(pool.clone())
        .record(pass, &[], &[])
        .await
        .unwrap();
    let ui = store_postgres::testing::as_component(&pool, domain::config::Component::Ui).await;
    let observations = Observations::new(ui);

    let first = newer(&observations, None).await.unwrap();
    let second = newer(&observations, Some(pass)).await.unwrap();

    assert_eq!(first.map(|(at, _)| at), Some(pass));
    assert!(second.is_none());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn indexes_the_events_appended_while_it_follows_the_log(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let writer =
        store_postgres::testing::as_component(&pool, domain::config::Component::Scheduler).await;
    let writer = PgEventLog::new(writer);
    let ui = store_postgres::testing::as_component(&pool, domain::config::Component::Ui).await;
    let log = PgEventLog::new(ui);
    let stopping = CancellationToken::new();
    let state = AppState::new(
        config(&dir),
        Gate::As(None),
        store(&dir),
        models::Models::none(),
        stopping.clone(),
    );
    let appends = log.appends().await.unwrap();
    let mut gained = state.subscribe();
    let following = tokio::spawn(follow_log(state.clone(), log, appends, Position::default()));

    let id = writer.append(&escalated()).await.unwrap();

    tokio::time::timeout(Duration::from_secs(20), gained.changed())
        .await
        .expect("the index gained nothing")
        .unwrap();
    assert_eq!(state.index().position(&id.to_string()), Some(0));
    stopping.cancel();
    following.await.unwrap();
}

fn escalated() -> domain::event::NewEvent {
    use domain::event::{Cause, NewEvent, Source, Ticket, TicketEscalated};
    NewEvent::new(
        Source::Scheduler,
        jiff::Timestamp::now(),
        &Cause::start(),
        TicketEscalated {
            ticket: Ticket {
                forge: "github".into(),
                repository: "acme/shop".into(),
                issue: 1,
            },
            run_id: None,
            reason: "attempts spent".into(),
        },
    )
}
