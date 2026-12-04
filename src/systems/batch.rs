//! Function runs at the writer that share one commit. Runs that come while the writer is busy (with another run,
//! or with a commit being flushed to the disk) wait for it; when a run ends and another such run is waiting, it
//! leaves its transaction open for that one and waits for the commit instead of making its own. The last run of the
//! batch commits for all of them: one flush. With no run waiting, a run commits as soon as it ends, as it always
//! did: nothing waits to gather a batch.
//!
//! Every run's answer waits for its batch's commit. A run that fails undoes only itself (its savepoint). A commit
//! that fails fails every run in the batch. A statement that ends the whole transaction (SQLite does this for a
//! write stopped part-way, or a full disk) undoes the runs before it in the batch: those are run again, alone.
//! A batch takes runs for `BUDGET` from its beginning; a run that joined it and is still going past then is
//! stopped (at its next data call, or by the script's clock), undone, and run again alone (`func::Batch`).
//!
//! Whatever else takes the writer (`System::conn`, `conn_until`, a read on the writer) commits an open batch
//! first, so nothing but the batch's own runs ever sees what it has not committed.

use super::{System, Writer};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a batch takes runs, from its beginning. A run that finished waits at most this, and one statement of a
/// run after it, for the batch's commit.
pub const BUDGET: Duration = Duration::from_millis(10);

/// How a batch ended, for a run in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Committed.
    Kept,
    /// Its commit failed: nothing of it is kept.
    Lost(String),
    /// A statement of a run after this one ended the whole transaction: nothing of it is kept, and this run is to
    /// be run again, alone.
    Undone,
    /// This run's own statement ended the whole transaction: what its run answered stands.
    Undid,
}

/// The batches of one system's writer.
#[derive(Default)]
pub(super) struct Batches {
    state: Mutex<State>,
    ended: Condvar,
    /// Runs waiting for the writer that may join a batch: a run that ends leaves its batch open only for one.
    waiting: AtomicUsize,
}

#[derive(Default)]
struct State {
    /// The batch open on the writer: its number and when it began.
    open: Option<(u64, Instant)>,
    /// The last batch's number.
    last: u64,
    /// The batches with runs waiting for their end: how many wait, and how it ended once it has.
    waits: HashMap<u64, (usize, Option<End>)>,
}

impl Batches {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The writer as a function run holds it: in a batch, or (when one could not begin) on its own, as before batches.
/// Dropped without `finish`, its batch is committed and its runs told.
pub struct Joined<'a> {
    writer: Option<Writer<'a>>,
    sys: &'a System,
    /// The batch it is in: its number, when it began, and whether runs before this one are in it.
    batch: Option<(u64, Instant, bool)>,
}

impl std::ops::Deref for Joined<'_> {
    type Target = crate::db::Connection;

    fn deref(&self) -> &crate::db::Connection {
        self.writer.as_ref().expect("held until finished")
    }
}

impl Joined<'_> {
    /// What the run is told of its batch (`func::Call::batch`).
    pub fn batch(&self) -> Option<crate::func::Batch> {
        self.batch.map(|(_, began, joined)| crate::func::Batch { began, joined })
    }

    /// The run has ended: its batch is committed, or with `may_wait` and another run waiting to join, left open for
    /// that one while this waits for the commit. How the batch ended.
    pub fn finish(mut self, may_wait: bool) -> End {
        let writer = self.writer.take().expect("finished once");
        let Some((number, began, _)) = self.batch else { return End::Kept };
        let batches = &self.sys.batches;
        let mut state = batches.state();
        if !writer.in_transaction() {
            self.sys.settle(&writer, &mut state);
            return End::Undid;
        }
        if !(may_wait && batches.waiting.load(Ordering::SeqCst) > 0 && began.elapsed() < BUDGET) {
            return self.sys.settle(&writer, &mut state);
        }
        state.waits.entry(number).or_default().0 += 1;
        // Let go of the writer with the transaction open: it neither trims the log nor tells the cache (`Writer`).
        drop(writer);
        loop {
            if let Some((left, Some(end))) = state.waits.get_mut(&number) {
                let end = end.clone();
                *left -= 1;
                if *left == 0 {
                    state.waits.remove(&number);
                }
                return end;
            }
            // Woken when it ends; or, if nobody has ended it by the time it was to, it ends it itself: one waiting
            // to join may have given up on the writer.
            let left = (began + BUDGET).saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
            state = batches.ended.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0;
            if state.waits.get(&number).is_some_and(|w| w.1.is_none()) && began.elapsed() >= BUDGET {
                // Never waiting for the writer while holding the batches: whoever holds it may be about to end it.
                drop(state);
                if let Ok(held) = self.sys.conn.try_lock() {
                    let writer = Writer(held, &self.sys.cache);
                    let mut state = batches.state();
                    if state.open.is_some_and(|(n, _)| n == number) {
                        self.sys.settle(&writer, &mut state);
                    }
                }
                state = batches.state();
            }
        }
    }
}

impl Drop for Joined<'_> {
    fn drop(&mut self) {
        if let Some(writer) = self.writer.take() {
            let mut state = self.sys.batches.state();
            self.sys.settle(&writer, &mut state);
        }
    }
}

impl System {
    /// The writer for a function run at the writer: in the batch open there when `may_join` and it is younger than
    /// `BUDGET`, else in one it begins, having committed any batch that was open.
    pub fn join(&self, may_join: bool) -> Joined<'_> {
        crate::cache::would_wait();
        if may_join {
            self.batches.waiting.fetch_add(1, Ordering::SeqCst);
        }
        let writer = Writer(self.conn.lock().unwrap_or_else(|e| e.into_inner()), &self.cache);
        if may_join {
            self.batches.waiting.fetch_sub(1, Ordering::SeqCst);
        }
        let mut state = self.batches.state();
        if let Some((number, began)) = state.open {
            if may_join && began.elapsed() < BUDGET && writer.in_transaction() {
                drop(state);
                return Joined { writer: Some(writer), sys: self, batch: Some((number, began, true)) };
            }
            self.settle(&writer, &mut state);
        }
        // Could it not begin (another process holds the file's write lock past the wait), the run begins its own
        // transaction and fails there as it did before batches.
        if writer.execute_batch("BEGIN IMMEDIATE").is_err() {
            return Joined { writer: Some(writer), sys: self, batch: None };
        }
        state.last += 1;
        let (number, began) = (state.last, Instant::now());
        state.open = Some((number, began));
        drop(state);
        Joined { writer: Some(writer), sys: self, batch: Some((number, began, false)) }
    }

    /// Commits the batch open on the writer, if one is: for whatever takes the writer other than a run that joins.
    pub(super) fn commit_open(&self, writer: &crate::db::Connection) {
        let mut state = self.batches.state();
        if state.open.is_some() {
            self.settle(writer, &mut state);
        }
    }

    /// Ends the open batch, tells its runs how, and returns it. After a commit the cache is told (what the batch's
    /// runs read, other connections now see).
    fn settle(&self, writer: &crate::db::Connection, state: &mut State) -> End {
        let Some((number, _)) = state.open.take() else { return End::Kept };
        // A run's deadline is not the commit's.
        let _ = writer.stop_at(None);
        let end = match writer.in_transaction() {
            false => End::Undone,
            true => match writer.execute_batch("COMMIT") {
                Ok(()) => End::Kept,
                Err(e) => {
                    // A commit that failed may leave the transaction open (a deferred constraint): undone here.
                    if writer.in_transaction() {
                        let _ = writer.execute_batch("ROLLBACK");
                    }
                    End::Lost(e.to_string())
                }
            },
        };
        if let Some(waiting) = state.waits.get_mut(&number) {
            waiting.1 = Some(end.clone());
        }
        self.cache.wrote();
        self.batches.ended.notify_all();
        end
    }
}
