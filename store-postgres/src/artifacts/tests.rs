use domain::budget::{Tokens, Usage};
use domain::config::Component;
use domain::outcome::Role;
use domain::repo::RepoRef;
use domain::run::CommitId;
use domain::run::Model;
use domain::run::RunEnd;
use domain::ticket::IssueNumber;

use super::*;
use crate::testing::as_component;

const SESSION: &str = "sessions/w/t_s1.jsonl";

async fn store(pool: &PgPool) -> PgArtifactStore {
    PgArtifactStore::new(as_component(pool, Component::Scheduler).await)
}

fn run(id: &str) -> RunId {
    RunId(id.into())
}

fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(issue),
    }
}

fn manifest(id: &str, issue: u64, started_at: &str) -> Manifest {
    Manifest {
        run: run(id),
        ticket: ticket(issue),
        role: Role::Author,
        charge: None,
        model: Model("claude-opus-5-5".into()),
        base: CommitId("abc123".into()),
        reviewed: None,
        broker_projects: Vec::new(),
        mirrors: Vec::new(),
        session: None,
        usage: Usage::default(),
        started_at: started_at.parse().unwrap(),
        ended_at: None,
        end: None,
        bundle: None,
    }
}

/// A store that holds the manifest of `r1`.
async fn store_with_a_run(pool: &PgPool) -> PgArtifactStore {
    let store = store(pool).await;
    store
        .save_manifest(&manifest("r1", 1, "2026-12-13T10:00:00Z"))
        .await
        .unwrap();
    store
}

fn ids(manifests: &[Manifest]) -> Vec<&str> {
    manifests.iter().map(|m| m.run.0.as_str()).collect()
}

/// More than two parts, no two of which are alike.
fn long_content() -> Vec<u8> {
    (0..u32::try_from(PART).unwrap() * 5 / 8)
        .flat_map(u32::to_le_bytes)
        .collect()
}

async fn whole_state(store: &PgArtifactStore, file: &str) -> Vec<u8> {
    let mut read = Vec::new();
    loop {
        let bytes = store
            .read_state(&run("r1"), file.as_ref(), read.len() as u64)
            .await
            .unwrap();
        if bytes.is_empty() {
            return read;
        }
        read.extend(bytes);
    }
}

#[sqlx::test]
async fn keeps_the_last_manifest_saved_of_a_run(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let ended = Manifest {
        end: Some(RunEnd::Cancelled),
        usage: Usage {
            tokens: Tokens(1200),
            cost: None,
        },
        ..manifest("r1", 1, "2026-12-13T10:00:00Z")
    };

    store.save_manifest(&ended).await.unwrap();

    assert_eq!(store.manifest(&run("r1")).await.unwrap(), Some(ended));
}

#[sqlx::test]
async fn finds_no_manifest_of_a_run_it_does_not_have(pool: PgPool) {
    let store = store(&pool).await;

    let found = store.manifest(&run("r1")).await.unwrap();

    assert_eq!(found, None);
}

#[sqlx::test]
async fn keeps_a_manifest_whose_text_holds_a_nul(pool: PgPool) {
    let store = store(&pool).await;
    let crashed = Manifest {
        end: Some(RunEnd::Crashed {
            reason: "before\0after".into(),
        }),
        ..manifest("r1", 1, "2026-12-13T10:00:00Z")
    };

    store.save_manifest(&crashed).await.unwrap();

    let kept = store.manifest(&run("r1")).await.unwrap().unwrap();
    assert!(matches!(
        kept.end,
        Some(RunEnd::Crashed { reason }) if reason == "before\u{fffd}after"
    ));
}

#[sqlx::test]
async fn lists_the_runs_of_a_ticket_alone_oldest_first(pool: PgPool) {
    let store = store(&pool).await;
    for (id, issue, started_at) in [
        ("late", 1, "2026-12-13T12:00:00Z"),
        ("other", 2, "2026-12-13T11:00:00Z"),
        ("early", 1, "2026-12-13T10:00:00Z"),
    ] {
        let manifest = manifest(id, issue, started_at);
        store.save_manifest(&manifest).await.unwrap();
    }

    let found = store.manifests(&ticket(1)).await.unwrap();

    assert_eq!(ids(&found), ["early", "late"]);
}

#[sqlx::test]
async fn lists_the_runs_started_from_an_instant_on_oldest_first(pool: PgPool) {
    let store = store(&pool).await;
    for (id, issue, started_at) in [
        ("late", 1, "2026-12-13T12:00:00Z"),
        ("at", 2, "2026-12-13T11:00:00Z"),
        ("before", 1, "2026-12-13T10:59:59Z"),
    ] {
        let manifest = manifest(id, issue, started_at);
        store.save_manifest(&manifest).await.unwrap();
    }

    let found = store
        .manifests_since("2026-12-13T11:00:00Z".parse().unwrap())
        .await
        .unwrap();

    assert_eq!(ids(&found), ["at", "late"]);
}

#[sqlx::test]
async fn hands_back_a_bundle_of_several_parts_as_it_was(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let (saved, fetched) = (dir.path().join("saved"), dir.path().join("fetched"));
    std::fs::write(&saved, long_content()).unwrap();
    store.save_bundle(&run("r1"), &saved).await.unwrap();

    store.fetch_bundle(&run("r1"), &fetched).await.unwrap();

    assert!(std::fs::read(&fetched).unwrap() == long_content());
}

#[sqlx::test]
async fn lets_the_publisher_read_what_a_run_left(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let (saved, fetched) = (dir.path().join("saved"), dir.path().join("fetched"));
    std::fs::write(&saved, "a bundle").unwrap();
    store.save_bundle(&run("r1"), &saved).await.unwrap();
    let publisher = PgArtifactStore::new(as_component(&pool, Component::Publisher).await);

    let manifest = publisher.manifest(&run("r1")).await.unwrap();
    publisher.fetch_bundle(&run("r1"), &fetched).await.unwrap();

    assert!(manifest.is_some());
    assert_eq!(std::fs::read(&fetched).unwrap(), b"a bundle");
}

#[sqlx::test]
async fn replaces_a_longer_bundle_by_the_last_one_saved(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("bundle");
    std::fs::write(&bundle, long_content()).unwrap();
    store.save_bundle(&run("r1"), &bundle).await.unwrap();
    std::fs::write(&bundle, "short").unwrap();

    store.save_bundle(&run("r1"), &bundle).await.unwrap();

    store.fetch_bundle(&run("r1"), &bundle).await.unwrap();
    assert_eq!(std::fs::read(&bundle).unwrap(), b"short");
}

#[sqlx::test]
async fn says_a_bundle_it_does_not_have_is_not_found(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let dir = tempfile::tempdir().unwrap();

    let result = store
        .fetch_bundle(&run("r1"), &dir.path().join("bundle"))
        .await;

    assert!(matches!(result, Err(PortError::NotFound(_))), "{result:?}");
}

#[sqlx::test]
async fn refuses_a_bundle_over_its_limit(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("bundle");
    let file = std::fs::File::create(&bundle).unwrap();
    file.set_len(MAX_BUNDLE + 1).unwrap();

    let result = store.save_bundle(&run("r1"), &bundle).await;

    let error = result.unwrap_err().to_string();
    assert!(error.contains("larger than 512 MiB"), "{error}");
}

#[sqlx::test]
async fn refuses_a_state_over_its_limit(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(dir.path().join("session")).unwrap();
    file.set_len(MAX_STATE + 1).unwrap();

    let result = store
        .save_state(&run("r1"), dir.path(), &["session".into()])
        .await;

    let error = result.unwrap_err().to_string();
    assert!(error.contains("larger than 256 MiB"), "{error}");
}

#[sqlx::test]
async fn refuses_to_let_a_growing_file_past_the_limit_of_a_state(pool: PgPool) {
    let store = store_with_a_run(&pool).await;

    let result = store
        .append_state(&run("r1"), SESSION.as_ref(), MAX_STATE, b"x")
        .await;

    let error = result.unwrap_err().to_string();
    assert!(error.contains("larger than 256 MiB"), "{error}");
}

#[sqlx::test]
async fn reads_a_file_that_grew_as_one(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let content = long_content();
    let (first, rest) = content.split_at(10);
    for (at, bytes) in [(0, first), (10, rest)] {
        store
            .append_state(&run("r1"), SESSION.as_ref(), at, bytes)
            .await
            .unwrap();
    }

    let read = whole_state(&store, SESSION).await;

    assert!(read == content);
}

#[sqlx::test]
async fn keeps_once_what_is_appended_twice_at_the_same_place(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    for (at, bytes) in [(0, "one\n"), (4, "two\n"), (4, "two\nthree\n")] {
        store
            .append_state(&run("r1"), SESSION.as_ref(), at, bytes.as_bytes())
            .await
            .unwrap();
    }

    let read = whole_state(&store, SESSION).await;

    assert_eq!(read, b"one\ntwo\nthree\n");
}

#[sqlx::test]
async fn reads_a_file_from_the_middle_of_a_part(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    for (at, bytes) in [(0, "one\n"), (4, "two\n")] {
        store
            .append_state(&run("r1"), SESSION.as_ref(), at, bytes.as_bytes())
            .await
            .unwrap();
    }

    let read = store
        .read_state(&run("r1"), SESSION.as_ref(), 2)
        .await
        .unwrap();

    assert_eq!(read, b"e\ntwo\n");
}

#[sqlx::test]
async fn reads_nothing_past_the_end_of_a_file(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    store
        .append_state(&run("r1"), SESSION.as_ref(), 0, b"one\n")
        .await
        .unwrap();

    let read = store
        .read_state(&run("r1"), SESSION.as_ref(), 9)
        .await
        .unwrap();

    assert_eq!(read, b"");
}

#[sqlx::test]
async fn replaces_the_whole_state_by_the_files_saved(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    store
        .append_state(&run("r1"), "recorded".as_ref(), 0, b"while running")
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("sessions/w")).unwrap();
    std::fs::write(dir.path().join(SESSION), long_content()).unwrap();

    store
        .save_state(&run("r1"), dir.path(), &[SESSION.into()])
        .await
        .unwrap();

    let files = store.state_files(&run("r1")).await.unwrap();
    assert_eq!(files, [PathBuf::from(SESSION)]);
    assert!(whole_state(&store, SESSION).await == long_content());
}

#[sqlx::test]
async fn replaces_what_an_append_still_under_way_adds(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("session"), "whole").unwrap();
    let mut append = pool.begin().await.unwrap();
    insert_state(&mut append, &run("r1"), "session", 3, b"late")
        .await
        .unwrap();
    let saving = tokio::spawn({
        let (store, root) = (store.clone(), dir.path().to_owned());
        async move {
            store
                .save_state(&run("r1"), &root, &["session".into()])
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    append.commit().await.unwrap();

    let saved = saving.await.unwrap();

    assert!(saved.is_ok(), "{saved:?}");
    assert_eq!(whole_state(&store, "session").await, b"whole");
}

#[sqlx::test]
async fn refuses_to_store_the_file_a_link_names(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("secret"), "secret").unwrap();
    std::os::unix::fs::symlink(dir.path().join("secret"), dir.path().join("session")).unwrap();

    let result = store
        .save_state(&run("r1"), dir.path(), &["session".into()])
        .await;

    assert!(matches!(result, Err(PortError::Other(_))), "{result:?}");
    assert_eq!(
        store.state_files(&run("r1")).await.unwrap(),
        Vec::<PathBuf>::new()
    );
}

#[sqlx::test]
async fn erases_all_it_keeps_of_a_run_and_nothing_of_the_others(pool: PgPool) {
    let store = store_with_a_run(&pool).await;
    let other = manifest("r2", 1, "2026-12-13T10:00:00Z");
    store.save_manifest(&other).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("bundle");
    std::fs::write(&bundle, "commits").unwrap();
    for id in ["r1", "r2"] {
        store.save_bundle(&run(id), &bundle).await.unwrap();
        store
            .append_state(&run(id), SESSION.as_ref(), 0, b"one\n")
            .await
            .unwrap();
    }

    store.erase(&run("r1")).await.unwrap();

    let left: Vec<String> = sqlx::query_scalar(
        "SELECT run_id FROM run_manifests UNION ALL SELECT run_id FROM run_bundles \
         UNION ALL SELECT run_id FROM run_state",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(left, ["r2", "r2", "r2"]);
}

#[sqlx::test]
async fn erases_nothing_of_a_run_it_does_not_have(pool: PgPool) {
    let store = store(&pool).await;

    let result = store.erase(&run("r1")).await;

    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn says_nothing_of_the_database_in_a_failure_to_try_again() {
    let store = PgArtifactStore::new(crate::testing::unreachable());

    let result = store.manifest(&run("r1")).await;

    let Err(PortError::Transient(error)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(error.to_string(), "the artifact store's database failed");
}

#[sqlx::test]
async fn refuses_the_ui_the_bundles_and_every_write(pool: PgPool) {
    store_with_a_run(&pool).await;
    let ui = as_component(&pool, Component::Ui).await;
    let queries = [
        "SELECT part_bytes FROM run_bundles",
        "INSERT INTO run_state VALUES ('r1', 'f', 0, 'x')",
        "UPDATE run_manifests SET manifest = '{}'",
        "DELETE FROM run_manifests",
        "DELETE FROM run_state",
    ];

    for query in queries {
        let refused = sqlx::query(query).execute(&ui).await;

        assert!(
            matches!(&refused, Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42501")),
            "{query}: {refused:?}"
        );
    }
}
