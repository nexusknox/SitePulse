//! Automatic, periodic website checks.
//!
//! The scheduler is one Tokio task that wakes up every few seconds, asks
//! the database which enabled websites are due (see
//! [`Website::due_for_check`]), and spawns one task per due website.
//!
//! - **Concurrency limit:** every check task must take a permit from a
//!   [`Semaphore`] before sending its request, so at most
//!   `max_concurrent_checks` requests run at once. Extra tasks wait.
//! - **No overlapping checks:** [`InFlight`] remembers which websites are
//!   being checked. A website that is already being checked (by the
//!   scheduler or by "Check now") is skipped until that check finishes.
//!   Right before sending the request, each task re-reads the website
//!   ([`Website::find_due`]): the due list may be a few moments old, and in
//!   the meantime the website may have been checked, edited, disabled or
//!   deleted.
//! - **Failure isolation:** each check runs in its own task. Network
//!   failures are stored as "down" results, database errors are logged, and
//!   even a panic only ends that one task.
//! - **Shutdown:** when the shutdown signal arrives the scheduler stops
//!   starting checks, gives running checks a grace period to finish, then
//!   aborts any that are left.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use crate::models::website::Website;
use crate::services::monitor::{self, Checker};

/// How often the scheduler looks for due websites. The shortest allowed
/// monitoring interval is 30 seconds, so checks start at most this late.
pub const DEFAULT_TICK: Duration = Duration::from_secs(5);

/// The set of website IDs currently being checked.
///
/// Cloning an `InFlight` gives another handle to the same set. A plain
/// `std::sync::Mutex` is the right tool here: the lock is only held for a
/// single `HashSet` insert or remove and never across an `.await`, so it
/// can't block the async runtime for any meaningful time.
#[derive(Debug, Clone, Default)]
pub struct InFlight {
    ids: Arc<Mutex<HashSet<i64>>>,
}

impl InFlight {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `website_id` as being checked. Returns `None` if a check for it
    /// is already running.
    ///
    /// The returned guard un-marks the website when it is dropped, which
    /// also happens if the task holding it panics or is aborted, so a
    /// website can never get stuck as "in flight".
    pub fn try_claim(&self, website_id: i64) -> Option<CheckGuard> {
        let mut ids = self.ids.lock().unwrap_or_else(PoisonError::into_inner);
        ids.insert(website_id).then(|| CheckGuard {
            ids: Arc::clone(&self.ids),
            website_id,
        })
    }

    /// Whether a check for `website_id` is running.
    pub fn contains(&self, website_id: i64) -> bool {
        self.ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&website_id)
    }
}

/// Proof that this task owns the check for one website. See
/// [`InFlight::try_claim`].
#[derive(Debug)]
pub struct CheckGuard {
    ids: Arc<Mutex<HashSet<i64>>>,
    website_id: i64,
}

impl Drop for CheckGuard {
    fn drop(&mut self) {
        // `PoisonError::into_inner` keeps working even if another thread
        // panicked while holding the lock; the set itself is still valid.
        self.ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.website_id);
    }
}

/// Runs website checks automatically. Create it with [`Scheduler::new`]
/// and start it with [`Scheduler::run`].
pub struct Scheduler {
    pool: SqlitePool,
    http: Checker,
    in_flight: InFlight,
    permits: Arc<Semaphore>,
    tick: Duration,
    shutdown_grace: Duration,
}

impl Scheduler {
    /// `request_timeout` should match the HTTP client's timeout; on shutdown
    /// running checks get slightly longer than that to finish.
    pub fn new(
        pool: SqlitePool,
        http: Checker,
        in_flight: InFlight,
        max_concurrent_checks: usize,
        request_timeout: Duration,
    ) -> Self {
        Self {
            pool,
            http,
            in_flight,
            permits: Arc::new(Semaphore::new(max_concurrent_checks.max(1))),
            tick: DEFAULT_TICK,
            shutdown_grace: request_timeout + Duration::from_secs(2),
        }
    }

    /// Changes how often the scheduler looks for due websites (used by
    /// tests to avoid waiting several seconds).
    pub fn with_tick(mut self, tick: Duration) -> Self {
        self.tick = tick;
        self
    }

    /// Runs until `shutdown` changes to `true` (or its sender is dropped).
    ///
    /// `tokio::select!` waits on several futures at once and runs the branch
    /// of whichever finishes first: the next tick, a finished check task,
    /// or the shutdown signal.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        tracing::info!(
            max_concurrent_checks = self.permits.available_permits(),
            tick = ?self.tick,
            "scheduler started"
        );

        let mut tasks = JoinSet::new();
        let mut ticker = tokio::time::interval(self.tick);
        // If a tick is missed (e.g. a slow database query), wait a full tick
        // instead of firing several ticks back to back.
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = ticker.tick() => self.start_due_checks(&mut tasks).await,
                // Reap finished tasks so the JoinSet doesn't grow forever.
                // The `if` guard disables this branch while the set is empty,
                // because `join_next` would return `None` immediately.
                Some(result) = tasks.join_next(), if !tasks.is_empty() => log_task_result(result),
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }

        self.stop(tasks).await;
    }

    /// Spawns a check task for every due website that isn't already being
    /// checked.
    async fn start_due_checks(&self, tasks: &mut JoinSet<()>) {
        let due = match Website::due_for_check(&self.pool).await {
            Ok(due) => due,
            Err(err) => {
                tracing::error!(%err, "scheduler could not load due websites");
                return;
            }
        };

        for website in due {
            let Some(guard) = self.in_flight.try_claim(website.id) else {
                continue;
            };
            let pool = self.pool.clone();
            let http = self.http.clone();
            let permits = Arc::clone(&self.permits);

            tasks.spawn(async move {
                // Held until the task ends, keeping the website marked as
                // in flight while it waits for a permit and while it runs.
                let _guard = guard;
                // Fails only once the semaphore is closed during shutdown;
                // checks still waiting for a permit then end quietly.
                let Ok(_permit) = permits.acquire_owned().await else {
                    return;
                };
                // The task may have waited for its permit for a while. Load
                // the website again so an edit, a disable, a deletion or a
                // "Check now" in the meantime is respected.
                let website = match Website::find_due(&pool, website.id).await {
                    Ok(Some(current)) => current,
                    Ok(None) => return,
                    Err(err) => {
                        tracing::error!(website_id = website.id, %err, "could not reload website before its check");
                        return;
                    }
                };
                if let Err(err) = monitor::check_website(&pool, &http, &website).await {
                    tracing::error!(website_id = website.id, %err, "failed to store check result");
                }
            });
        }
    }

    async fn stop(self, mut tasks: JoinSet<()>) {
        tracing::info!(running = tasks.len(), "scheduler stopping");
        // Wake checks that are still waiting for a permit so they exit
        // without sending a request.
        self.permits.close();

        let drain = async {
            while let Some(result) = tasks.join_next().await {
                log_task_result(result);
            }
        };
        if tokio::time::timeout(self.shutdown_grace, drain)
            .await
            .is_err()
        {
            tracing::warn!(
                remaining = tasks.len(),
                "checks did not finish in time; aborting"
            );
            tasks.shutdown().await;
        }
        tracing::info!("scheduler stopped");
    }
}

fn log_task_result(result: Result<(), tokio::task::JoinError>) {
    if let Err(err) = result
        && err.is_panic()
    {
        tracing::error!(%err, "website check task panicked");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_is_exclusive_until_guard_dropped() {
        let in_flight = InFlight::new();
        let guard = in_flight.try_claim(7).unwrap();
        assert!(in_flight.contains(7));
        assert!(in_flight.try_claim(7).is_none());
        // Other websites are unaffected.
        assert!(in_flight.try_claim(8).is_some());

        drop(guard);
        assert!(!in_flight.contains(7));
        assert!(in_flight.try_claim(7).is_some());
    }

    #[test]
    fn clones_share_the_same_set() {
        let a = InFlight::new();
        let b = a.clone();
        let _guard = a.try_claim(1).unwrap();
        assert!(b.try_claim(1).is_none());
    }

    #[tokio::test]
    async fn guard_released_when_task_panics() {
        let in_flight = InFlight::new();
        let guard = in_flight.try_claim(3).unwrap();
        let handle = tokio::spawn(async move {
            let _guard = guard;
            panic!("simulated failure");
        });
        assert!(handle.await.unwrap_err().is_panic());
        assert!(!in_flight.contains(3));
    }
}
