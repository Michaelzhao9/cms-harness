//! Function runs at the writer that share one commit. Runs that come while the writer is busy (with another run,
//! or with a commit being flushed to the disk) wait for it; when a run ends and another such run is waiting, it
//! leaves its transaction open for that one and waits for the commit instead of making its own. The last run of the
//! batch commits for all of them: one flush. With no run waiting, a run commits as soon as it ends, as it always
//! did: nothing waits to gather a batch.
//!
//! Every run's answer waits for its batch's commit, and so does what it signalled: sent at the commit, in the order
//! the runs ended. A run that fails undoes only itself (its savepoint). A commit
//! that fails fails every run in the batch. A statement that ends the whole transaction (SQLite does this for a
//! write stopped part-way, or a full disk) undoes the runs before it in the batch: those are run again, alone.
//! A batch takes runs for `BUDGET` from its beginning; a run that joined it and is still going past then is
//! stopped (at its next data call, or by the script's clock), undone, and run again alone (`func::Batch`).
//!
//! Whatever else takes the writer (`System::conn`, `conn_until`, a read on the writer) commits an open batch
//! first, so nothing but the batch's own runs ever sees what it has not committed.
//!
//! On a system whose content lives in its own database (`owncoll::moved`), the batch has a transaction there too,
//! begun by its first run that writes a record (`owncoll::moved::There`): each run's records in a savepoint of its
//! own there, kept or undone with the run here. The batch commits on both sides, at once or there first
//! (`There::commit`); one undone here is undone there; one whose commit there fails first is undone here, its runs
//! told it was lost; one kept here whose commit there could not be made good asks for a catch-up.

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
    /// Kept in the system's own database, or perhaps, and not here (`owncoll::moved::Unkept::Unknown`): what of it
    /// is there comes here with the next catch-up.
    Unknown(String),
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
    /// The open batch's transaction in the system's own database, on a system whose content is there
    /// (`owncoll::moved::push_run`): committed with the batch, undone with it.
    there: Mutex<Option<crate::owncoll::moved::There>>,
    /// Batches committed there and here at once, and in turn (`owncoll::moved::There::commit`).
    moved: [AtomicUsize; 2],
    /// Runs whose records went there in a quick pass (`owncoll::moved::push_run`).
    quick: AtomicUsize,
    /// Its own database has shown a log line a pass of its did not write (`owncoll::moved::There::foreign`).
    foreign: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Its thread that writes a batch's quick passes there, kept between batches (`owncoll::moved::Threads`).
    away: std::sync::Arc<crate::owncoll::moved::Threads>,
    /// How long its batches take runs, in ms, when a test set it (`System::batch_budget_for_test`); 0: `BUDGET`.
    budget_ms: std::sync::atomic::AtomicU64,
}

#[derive(Default)]
struct State {
    /// The batch open on the writer: its number and when it began.
    open: Option<(u64, Instant)>,
    /// The last batch's number.
    last: u64,
    /// How many runs the open batch has taken.
    runs: usize,
    /// The batches with runs waiting for their end: how many wait, and how it ended once it has.
    waits: HashMap<u64, (usize, Option<End>)>,
    /// What the open batch's runs signalled, in the order they ended: sent once it is committed.
    signals: Vec<crate::func::Signal>,
}

impl Batches {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How long a batch takes runs: `BUDGET`, or what a test set.
    fn budget(&self) -> Duration {
        match self.budget_ms.load(Ordering::Relaxed) {
            0 => BUDGET,
            ms => Duration::from_millis(ms),
        }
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
        // The run is cut `BUDGET` after `began` (`func::Clock`): with a budget a test set, as long after its beginning.
        let later = self.sys.batches.budget().saturating_sub(BUDGET);
        self.batch.map(|(_, began, joined)| crate::func::Batch { began: began + later, joined })
    }

    /// The run has ended, with what it signalled (`func::Outcome::signals`): its batch is committed, or with
    /// `may_wait` and another run waiting to join, left open for that one while this waits for the commit. How the
    /// batch ended.
    pub fn finish(mut self, may_wait: bool, signals: Vec<crate::func::Signal>) -> End {
        let writer = self.writer.take().expect("finished once");
        let Some((number, began, _)) = self.batch else { return End::Kept };
        let batches = &self.sys.batches;
        let mut state = batches.state();
        if !writer.in_transaction() {
            self.sys.settle(&writer, &mut state);
            return End::Undid;
        }
        // Still holding the writer: after what the runs before it signalled, before what the ones after it will.
        state.signals.extend(signals);
        let budget = batches.budget();
        if !(may_wait && batches.waiting.load(Ordering::SeqCst) > 0 && began.elapsed() < budget) {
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
            let left = (began + budget).saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
            state = batches.ended.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0;
            if state.waits.get(&number).is_some_and(|w| w.1.is_none()) && began.elapsed() >= budget {
                // Never waiting for the writer while holding the batches: whoever holds it may be about to end it.
                drop(state);
                let held = match self.sys.conn.try_lock() {
                    Ok(held) => Some(held),
                    Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
                    Err(std::sync::TryLockError::WouldBlock) => None,
                };
                if let Some(held) = held {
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
            if may_join && began.elapsed() < self.batches.budget() && writer.in_transaction() {
                state.runs += 1;
                drop(state);
                return Joined { writer: Some(writer), sys: self, batch: Some((number, began, true)) };
            }
            self.settle(&writer, &mut state);
        }
        // The runs of the batch just committed read how it ended while this one begins: another process holding the
        // file's write lock keeps this run waiting, not them.
        drop(state);
        // With no batch open none is in a transaction: one left open would make the run's savepoint an inner one,
        // whose release keeps nothing, answered as kept. No path is known to leave one; should one, it is undone.
        if writer.in_transaction() {
            eprintln!("{} system {}: the writer was in a transaction with no batch open: undone", crate::appdata::utc_now(), self.name);
            let _ = writer.execute_batch("ROLLBACK");
        }
        // Could it not begin (another process holds the file's write lock past the wait), the run begins its own
        // transaction and fails there as it did before batches.
        if writer.execute_batch("BEGIN IMMEDIATE").is_err() {
            return Joined { writer: Some(writer), sys: self, batch: None };
        }
        let mut state = self.batches.state();
        state.last += 1;
        let (number, began) = (state.last, Instant::now());
        (state.open, state.runs) = (Some((number, began)), 1);
        drop(state);
        Joined { writer: Some(writer), sys: self, batch: Some((number, began, false)) }
    }

    /// For a test, in a debug build only (nothing in a release): this system's batches take runs for `budget` from
    /// their beginning in place of `BUDGET`, so that runs a test asks one after another fall into one batch.
    pub fn batch_budget_for_test(&self, budget: Duration) {
        if cfg!(debug_assertions) {
            self.batches.budget_ms.store(u64::try_from(budget.as_millis()).unwrap_or(u64::MAX).max(1), Ordering::Relaxed);
        }
    }

    /// The open batch's transaction in the system's own database, for the run that holds the writer.
    pub(crate) fn there(&self) -> MutexGuard<'_, Option<crate::owncoll::moved::There>> {
        self.batches.there.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Of its batches that wrote records to its own database: how many committed there and here at once, and how
    /// many in turn (`owncoll::moved::There::commit`).
    pub fn moved_commits(&self) -> (usize, usize) {
        (self.batches.moved[0].load(Ordering::Relaxed), self.batches.moved[1].load(Ordering::Relaxed))
    }

    /// Of the runs that sent records to its own database in a batch, how many did so in a quick pass, the batch
    /// having looked there already (`owncoll::moved::push_run`).
    pub fn quick_passes(&self) -> usize {
        self.batches.quick.load(Ordering::Relaxed)
    }

    pub(crate) fn foreign_lines(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.batches.foreign.clone()
    }

    /// Its thread that writes a batch's quick passes there, kept between batches (`owncoll::moved::Threads`).
    pub(crate) fn away_thread(&self) -> std::sync::Arc<crate::owncoll::moved::Threads> {
        self.batches.away.clone()
    }

    /// How many threads that write a batch's quick passes there it started, and how many times a batch lent one its
    /// connection there (`owncoll::moved::Threads`).
    pub fn away_threads(&self) -> (usize, usize) {
        (self.batches.away.started.load(Ordering::Relaxed), self.batches.away.lent.load(Ordering::Relaxed))
    }

    /// A run is waiting for the writer to join the open batch (`join`).
    pub(crate) fn joining(&self) -> bool {
        self.batches.waiting.load(Ordering::SeqCst) > 0
    }

    pub(crate) fn passed_quick(&self) {
        self.batches.quick.fetch_add(1, Ordering::Relaxed);
    }

    /// Commits the batch open on the writer, if one is: for whatever takes the writer other than a run that joins.
    pub(super) fn commit_open(&self, writer: &crate::db::Connection) {
        let mut state = self.batches.state();
        if state.open.is_some() {
            self.settle(writer, &mut state);
        }
    }

    /// Ends the open batch, tells its runs how, and returns it. After a commit the cache is told (what the batch's
    /// runs read, other connections now see), and what its runs signalled is sent, before any of them is answered.
    fn settle(&self, writer: &crate::db::Connection, state: &mut State) -> End {
        let Some((number, began)) = state.open.take() else { return End::Kept };
        let signals = std::mem::take(&mut state.signals);
        // A run's deadline is not the commit's.
        let _ = writer.stop_at(None);
        // Its records in the system's own database, on a system whose content is there: committed with it there.
        let there = self.there().take();
        let end = match writer.in_transaction() {
            false => {
                if let Some(there) = there {
                    there.undo();
                }
                End::Undone
            }
            true => match there {
                Some(there) => match there.commit(writer, began) {
                    Ok(kept) => {
                        if kept == crate::owncoll::moved::Kept::Behind {
                            self.catch_up_soon();
                        }
                        self.batches.moved[usize::from(kept == crate::owncoll::moved::Kept::InTurn)].fetch_add(1, Ordering::Relaxed);
                        End::Kept
                    }
                    // What one side kept and the other did not is made good by the next catch-up.
                    Err(crate::owncoll::moved::Unkept::Lost(e)) => {
                        self.catch_up_soon();
                        End::Lost(e)
                    }
                    Err(crate::owncoll::moved::Unkept::Unknown(e)) => {
                        self.catch_up_soon();
                        End::Unknown(e)
                    }
                    // Undone on both sides, its runs each run again alone, with a look there of their own.
                    Err(crate::owncoll::moved::Unkept::Again(why)) => {
                        eprintln!("{} system {}: 这一批运行写进系统自己的数据库时没有成功（{why}），一次一次重新运行。", crate::appdata::utc_now(), self.name);
                        End::Undone
                    }
                },
                None => match (Instant::now(), writer.execute_batch("COMMIT")) {
                    (committing, Ok(())) => {
                        crate::owncoll::moved::timing::here_only(began, committing, state.runs);
                        End::Kept
                    }
                    (_, Err(e)) => {
                        // A commit that failed may leave the transaction open (a deferred constraint): undone here.
                        if writer.in_transaction() {
                            let _ = writer.execute_batch("ROLLBACK");
                        }
                        End::Lost(e.to_string())
                    }
                },
            },
        };
        if let Some(waiting) = state.waits.get_mut(&number) {
            waiting.1 = Some(end.clone());
        }
        self.cache.wrote();
        if end == End::Kept {
            crate::func::send_signals(self, signals, false);
        }
        self.batches.ended.notify_all();
        end
    }
}
