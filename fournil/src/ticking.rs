//! The loop the puller and the scheduler run in, and the signals that stop every role.

use std::error::Error;

use tokio_util::sync::CancellationToken;
use tracing::{error, info};

/// Ticks at once, then after each `pause`, waiting for `ready` before each tick. A tick under way
/// when `shutdown` is cancelled runs to its end, and none starts after it.
pub async fn reconcile(
    shutdown: &CancellationToken,
    mut ready: impl AsyncFnMut(),
    mut tick: impl AsyncFnMut(),
    mut pause: impl AsyncFnMut(),
) {
    while !shutdown.is_cancelled() {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            () = ready() => {}
        }
        tracing::debug!("tick");
        tick().await;
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            () = pause() => {}
        }
    }
}

/// Runs one role among several of a process: however it ends, even by a panic, it stops the others
/// through `shutdown`. Its error is logged, since the process ends on one alone.
///
/// # Errors
///
/// The role's.
pub async fn stopping_the_others<E: std::error::Error>(
    shutdown: &CancellationToken,
    role: impl Future<Output = Result<(), E>>,
) -> Result<(), E> {
    let _stops_the_others = shutdown.clone().drop_guard();
    let ended = role.await;
    if let Err(error) = &ended {
        error!(error = chain(error), "a role failed, the others stop");
    }
    ended
}

/// `error` with its causes, for what keeps only a text of it.
pub fn chain(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.ends_with(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

/// A token cancelled on the first `SIGTERM` or `SIGINT`.
///
/// # Panics
///
/// When the signal handlers cannot be installed, which only happens outside a Tokio runtime.
pub fn stop_on_signal() -> CancellationToken {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).expect("SIGINT handler");
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    tokio::spawn(async move {
        let name = tokio::select! {
            _ = interrupt.recv() => "SIGINT",
            _ = terminate.recv() => "SIGTERM",
        };
        info!(signal = name, "received a signal, stopping");
        cancel.cancel();
    });
    stop
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use store_postgres::Lease;
    use tokio::sync::watch;
    use tokio::task::JoinHandle;

    use super::*;

    fn lease(held: bool) -> (watch::Sender<bool>, Lease) {
        let (sender, receiver) = watch::channel(held);
        (sender, Lease::from(receiver))
    }

    fn stop_after(shutdown: &CancellationToken, after: Duration) -> JoinHandle<()> {
        let stop = shutdown.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            stop.cancel();
        })
    }

    async fn ten_seconds() {
        tokio::time::sleep(Duration::from_secs(10)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn ticks_at_once_then_every_interval() {
        let shutdown = CancellationToken::new();
        let ticks = AtomicU32::new(0);
        let (_held, mut lease) = lease(true);
        let stopper = stop_after(&shutdown, Duration::from_secs(25));

        reconcile(
            &shutdown,
            async || lease.held().await,
            async || {
                ticks.fetch_add(1, Ordering::SeqCst);
            },
            ten_seconds,
        )
        .await;

        stopper.await.unwrap();
        assert_eq!(ticks.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn finishes_the_tick_under_way_and_starts_no_other() {
        let shutdown = CancellationToken::new();
        let finished = AtomicU32::new(0);
        let (_held, mut lease) = lease(true);

        reconcile(
            &shutdown,
            async || lease.held().await,
            async || {
                shutdown.cancel();
                tokio::time::sleep(Duration::from_secs(5)).await;
                finished.fetch_add(1, Ordering::SeqCst);
            },
            ten_seconds,
        )
        .await;

        assert_eq!(finished.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn ticks_only_once_the_lock_is_held_again() {
        let shutdown = CancellationToken::new();
        let ticked_at = std::sync::Mutex::new(Vec::new());
        let start = tokio::time::Instant::now();
        let (held, mut lease) = lease(false);
        let regained = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(25)).await;
            held.send_replace(true);
            held
        });
        let stopper = stop_after(&shutdown, Duration::from_secs(30));

        reconcile(
            &shutdown,
            async || lease.held().await,
            async || {
                ticked_at.lock().unwrap().push(start.elapsed());
            },
            ten_seconds,
        )
        .await;

        stopper.await.unwrap();
        regained.await.unwrap();
        assert_eq!(*ticked_at.lock().unwrap(), [Duration::from_secs(25)]);
    }
}
