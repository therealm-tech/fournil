//! An engine's session between its files in a run's directory and the artifact store: recorded
//! while the engine writes it, restored for the run that resumes it.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::ports::artifacts::ArtifactStore;
use domain::ports::engine::Engine;
use domain::ports::{PortError, PortResult};
use domain::run::{RunId, SessionId};
use nix::fcntl::OFlag;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::time::Instant;
use tracing::{debug, warn};

use crate::{blocking, tree};

/// How often a running session's new lines go to the store: what a killed fournil may lose of
/// it, and how late a page following the run is.
pub const RECORD_EVERY: Duration = Duration::from_secs(1);
/// How long one recording may hold the run up, whose output and spending wait meanwhile.
const RECORD_DEADLINE: Duration = Duration::from_secs(5);
/// How long a run goes on unrecorded once the store failed.
const RECORD_AGAIN: Duration = Duration::from_secs(30);
/// The most one recording adds.
const RECORD_BYTES: u64 = 4 * 1024 * 1024;

/// Opens a file the agent may have put something else in place of: a link is refused, and a pipe
/// does not wait for a writer.
async fn open_regular(path: &Path) -> std::io::Result<tokio::fs::File> {
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
        .await?;
    if file.metadata().await?.is_file() {
        Ok(file)
    } else {
        Err(std::io::Error::other("not a regular file"))
    }
}

fn failed(error: std::io::Error) -> PortError {
    PortError::Other(error.into())
}

/// The most files a session may have: an engine writes one, but its agent can add as many more as
/// it likes under names that belong to the session.
pub const MAX_FILES: usize = 8;

/// The files of `session` in `engine_state` that hold something, relative to it.
pub async fn files(
    engine: &impl Engine,
    engine_state: &Path,
    session: &SessionId,
) -> PortResult<Vec<PathBuf>> {
    let root = engine_state.to_owned();
    let mut files = blocking(move || {
        let mut files = tree::files(&root)?;
        files.retain(|file| root.join(file).metadata().is_ok_and(|m| m.len() > 0));
        Ok(files)
    })
    .await?;
    files.retain(|file| file.to_str().is_some() && engine.holds_session(file, session));
    if files.len() > MAX_FILES {
        warn!(
            files = files.len(),
            "the session has too many files, leaving some out"
        );
        files.truncate(MAX_FILES);
    }
    Ok(files)
}

/// Writes `file`, as the store keeps it of `run`, to the same place under `into`.
pub async fn restore(
    artifacts: &impl ArtifactStore,
    run: &RunId,
    file: &Path,
    into: &Path,
) -> PortResult<()> {
    let target = into.join(file);
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(failed)?;
    }
    let mut written = tokio::fs::File::create(&target).await.map_err(failed)?;
    let mut at = 0;
    loop {
        let bytes = artifacts.read_state(run, file, at).await?;
        if bytes.is_empty() {
            break;
        }
        written.write_all(&bytes).await.map_err(failed)?;
        at += bytes.len() as u64;
    }
    written.flush().await.map_err(failed)
}

/// Copies a session to the store as the engine writes it.
pub struct Recorder {
    run: RunId,
    engine_state: PathBuf,
    /// The session the run resumes, which the run that held it stored whole: a copy cut short here
    /// would be taken for the latest.
    resumed: Option<SessionId>,
    following: Option<Following>,
    /// A session the store or its file refuses, left to the end of the run.
    refused: Option<SessionId>,
    /// When the store may be asked again, after it failed.
    again_at: Option<Instant>,
}

struct Following {
    session: SessionId,
    name: PathBuf,
    file: tokio::fs::File,
    /// How much of the file the store has.
    recorded: u64,
}

impl Recorder {
    pub fn new(run: RunId, engine_state: PathBuf, resumed: Option<SessionId>) -> Self {
        Self {
            run,
            engine_state,
            resumed,
            following: None,
            refused: None,
            again_at: None,
        }
    }

    /// Stores what `session` gained since the last call. A failure is only logged: the next call
    /// starts again from what the store has, and the whole session is saved at the run's end.
    pub async fn record(
        &mut self,
        engine: &impl Engine,
        artifacts: &impl ArtifactStore,
        session: Option<&SessionId>,
    ) {
        let Some(session) = session else { return };
        if self.resumed.as_ref() == Some(session) || self.refused.as_ref() == Some(session) {
            return;
        }
        if self.again_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        let followed = self
            .following
            .as_ref()
            .is_some_and(|f| f.session == *session);
        let recorded = tokio::time::timeout(RECORD_DEADLINE, async {
            if followed {
                self.gained(artifacts).await
            } else {
                self.follow(engine, artifacts, session).await
            }
        })
        .await
        .unwrap_or_else(|_| {
            Err(PortError::Transient(
                "the artifact store took too long".into(),
            ))
        });
        match recorded {
            Ok(()) => self.again_at = None,
            Err(PortError::Transient(error)) => {
                warn!(run = %self.run, %error, "cannot record the session yet");
                self.again_at = Some(Instant::now() + RECORD_AGAIN);
            }
            Err(error) => {
                warn!(run = %self.run, %error, "cannot record the session while the run goes on");
                self.refused = Some(session.clone());
            }
        }
    }

    /// Stores the file of `session` as it stands, at once: a session forked from a long one is
    /// never seen in part.
    async fn follow(
        &mut self,
        engine: &impl Engine,
        artifacts: &impl ArtifactStore,
        session: &SessionId,
    ) -> PortResult<()> {
        let mut files = files(engine, &self.engine_state, session).await?;
        files.truncate(1);
        let Some(name) = files.first() else {
            return Ok(());
        };
        let file = open_regular(&self.engine_state.join(name))
            .await
            .map_err(failed)?;
        let recorded = artifacts
            .save_state(&self.run, &self.engine_state, &files)
            .await?;
        debug!(run = %self.run, bytes = recorded, "recording the session");
        self.following = Some(Following {
            session: session.clone(),
            name: name.clone(),
            file,
            recorded,
        });
        Ok(())
    }

    async fn gained(&mut self, artifacts: &impl ArtifactStore) -> PortResult<()> {
        let Some(following) = &mut self.following else {
            return Ok(());
        };
        following
            .file
            .seek(SeekFrom::Start(following.recorded))
            .await
            .map_err(failed)?;
        let mut bytes = Vec::new();
        (&mut following.file)
            .take(RECORD_BYTES)
            .read_to_end(&mut bytes)
            .await
            .map_err(failed)?;
        if bytes.is_empty() {
            return Ok(());
        }
        artifacts
            .append_state(&self.run, &following.name, following.recorded, &bytes)
            .await?;
        following.recorded += bytes.len() as u64;
        debug!(run = %self.run, bytes = bytes.len(), "session recorded");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use domain::ports::artifacts::MockArtifactStore;
    use domain::ports::engine::MockEngine;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn leaves_a_store_that_hangs_alone_for_a_while() {
        let state = tempfile::tempdir().unwrap();
        std::fs::write(state.path().join("s1.jsonl"), "first").unwrap();
        let mut engine = MockEngine::new();
        engine.expect_holds_session().return_const(true);
        let mut store = MockArtifactStore::new();
        store
            .expect_save_state()
            .times(1)
            .returning(|_, _, _| Box::pin(std::future::pending()));
        let session = SessionId("s1".into());
        let mut recorder = Recorder::new(RunId("r1".into()), state.path().to_owned(), None);
        let start = Instant::now();
        recorder.record(&engine, &store, Some(&session)).await;

        recorder.record(&engine, &store, Some(&session)).await;

        assert!(start.elapsed() < RECORD_AGAIN);
    }
}
