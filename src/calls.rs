//! A call to a server function, through the door every call comes through: who is calling (a page's request, by
//! its session; or a member's own assistant, by the member), the surface's door, and the run on a reader or at the
//! writer. The web layer reads an HTTP request into a `func::Call` and answers with what this says (`web::func`); a
//! member's assistant (`assistant`) calls through here as that member, and so meets what their own request meets.

use crate::db::Connection;
use crate::func::{self, Again, Call};
use crate::systems::End;
use crate::site::Mode;
use crate::System;
use std::sync::Arc;
use serde_json::{json, Value};

/// What a function answered: the status and the body.
pub type Said = (u16, Value);

fn said(status: u16, why: &str) -> Said {
    (status, json!({ "error": why }))
}

/// How a run went: answered (and, on a reader, what is left to write down in the log); or it asked to write on a
/// reader and is to run again at the writer; or it asked for a service at the writer and is to run again on a reader.
pub(crate) enum Ran {
    Answered(Said, Option<Box<(Call, func::Outcome)>>),
    Writes,
    Fetches,
    /// In a batch at the writer it was stopped and undone (`Again::Alone`): to run again alone.
    Alone,
}

/// `asked`: the address the request came for, which `call.path` is not when the site's function answers on a
/// surface's own address (`ready`). It is the address a function is remembered by when it writes (`App::fn_writes`),
/// for that is all a request has to look it up by before it has a connection.
/// The door every call to a function comes through, and the file that answers it, loaded; or the refusal. A
/// surface only members may enter: its functions are behind the same door as its pages.
fn admit(sys: &System, conn: &Connection, mode: Mode, call: &Call) -> Result<Result<Arc<func::Loaded>, String>, Said> {
    let rel = call.path.trim_start_matches('/');
    let found = match mode {
        Mode::Live => {
            // The 端 and the function as kept, after one look at what they were read from (`func::Look`).
            let look = func::look(conn, &sys.fns, &call.path);
            match crate::ends::door(conn, &look.ends(conn, &sys.fns), rel, call.member.as_ref()) {
                crate::ends::Door::Open => {}
                crate::ends::Door::Login => return Err(said(401, "请先登录。")),
                crate::ends::Door::Refused => return Err(said(403, "你的账号不能用这个功能。")),
            }
            look.live(conn, &sys.fns, &call.path)
        }
        Mode::Preview => func::file_of(conn, mode, &call.path).map(|(name, source)| func::load(conn, mode, &name, &source)),
    };
    found.ok_or_else(|| said(404, "没有这个功能。"))
}

pub(crate) fn respond_as(sys: &System, conn: &Connection, mode: Mode, call: Call, asked: &str, reading: Option<&func::OnReader<'_>>) -> Ran {
    let found = match admit(sys, conn, mode, &call) {
        Ok(found) => found,
        Err(refused) => return Ran::Answered(refused, None),
    };
    let out = func::run_found(conn, sys, found, &call, mode == Mode::Preview, reading);
    match out.again {
        Again::AtWriter => return Ran::Writes,
        Again::OnReader => return Ran::Fetches,
        Again::Alone => return Ran::Alone,
        Again::No => {}
    }
    let resp = match (&out.error, mode) {
        // The script's own words go to the log (and to the builder in preview), never to a visitor.
        (Some(_), Mode::Live) => said(500, if out.unsure.is_some() || out.unknown { func::UNSURE } else { func::FAILED }),
        (Some(e), Mode::Preview) => (500, json!({ "error": e, "logs": out.logs })),
        (None, _) => (out.status, out.body.clone()),
    };
    match (mode, reading.is_some()) {
        (Mode::Live, false) => {
            func::record(conn, &call, &out);
            learn(&sys.fn_writes, asked, out.wrote);
            // What its caller needs once its batch has ended (`run_live`).
            Ran::Answered(resp, Some(Box::new((call, out))))
        }
        // The log is written at the writer, once the reader is given back.
        (Mode::Live, true) => Ran::Answered(resp, Some(Box::new((call, out)))),
        _ => Ran::Answered(resp, None),
    }
}

/// Whose call it is: how the member behind it is found, at the connection the function runs on.
#[derive(Clone)]
pub enum Who {
    /// A request: the member behind its session, if any; and on a surface's own address the site's function when
    /// the surface has none at that path (`ready`).
    Session { token: Option<String>, site_path: Option<String> },
    /// A member's assistant, calling for them (`as_member`): that member as they are now, when the function's
    /// surface takes their account; otherwise nobody, as for a page of another surface.
    Member(i64),
    /// A request to one of the system's routes (`appdata`): the member behind its session as the page it was sent
    /// from takes accounts (`members::sent_from`), for a route's address names no 端.
    Page { token: Option<String>, page: String },
}

impl Who {
    fn ready(&self, conn: &Connection, mut call: Call) -> Call {
        match self {
            Who::Session { token, site_path } => ready(conn, call, token.as_deref(), site_path.as_deref()),
            Who::Page { token, page } => {
                call.member = member(conn, token.as_deref(), page);
                call
            }
            Who::Member(id) => {
                // The system's own back end (`_server/`) is every 端's of the system: the member is themselves there.
                let path = call.path.trim_start_matches('/');
                let found = crate::members::by_id(conn, *id);
                let found = if path.starts_with(&format!("{}/", crate::appdata::SERVER)) { found } else { found.and_then(|m| m.on(&crate::ends::accounts_at(conn, path, false))) };
                call.member = found.map(|m| crate::members::member_json(&m));
                call
            }
        }
    }
}

/// A call a member's assistant makes for them, through the door a page's request comes through (`admit`) and run
/// the same way: whatever the function refuses that person, it refuses their assistant.
pub async fn as_member(sys: Arc<System>, call: Call, member: i64) -> Said {
    run_live(sys, call, Who::Member(member)).await
}

/// What a call would answer if it ran now, through the same door, with nothing it writes kept and nothing sent
/// outside (`func::rehearse`): what a member is shown before they approve a change.
pub async fn rehearse_as(sys: Arc<System>, call: Call, member: i64) -> Said {
    tokio::task::spawn_blocking(move || {
        let conn = sys.conn();
        let call = Who::Member(member).ready(&conn, call);
        let found = match admit(&sys, &conn, Mode::Live, &call) {
            Ok(found) => found,
            Err(refused) => return refused,
        };
        let out = func::rehearse(&conn, &sys, found, &call);
        match out.error {
            Some(_) => said(500, func::FAILED),
            None => (out.status, out.body),
        }
    })
    .await
    .unwrap_or_else(|e| said(500, &format!("服务器内部错误：{e}")))
}

/// A call from the frame of an admin's preview that is no request of its own (a message on a socket opened
/// there): the drafted function as a trial that keeps nothing, for whom the call already names.
pub async fn run_frame(sys: Arc<System>, call: Call) -> Said {
    tokio::task::spawn_blocking(move || {
        let conn = sys.conn();
        let asked = call.path.clone();
        match respond_as(&sys, &conn, Mode::Preview, call, &asked, None) {
            Ran::Answered(answer, _) => answer,
            Ran::Writes | Ran::Fetches | Ran::Alone => said(500, func::FAILED),
        }
    })
    .await
    .unwrap_or_else(|e| said(500, &format!("服务器内部错误：{e}")))
}

/// A live call, run: on a reader when it only reads, at the writer when it writes.
pub async fn run_live(app: Arc<System>, call: Call, who: Who) -> Said {
    let failed = |e: String| said(500, &format!("服务器内部错误：{e}"));
    // A function that only reads runs on a reader, beside the others; one that writes waits its turn at the
    // writer. Which is which is learnt from its runs (`App::fn_writes`): one that asks to write on a reader is
    // stopped there, having written nothing, and run again at the writer.
    let known = app.fn_writes.lock().unwrap_or_else(|e| e.into_inner()).contains(&call.path);
    if !known {
        let Some(room) = Room::take(&app) else { return said(503, BUSY) };
        let (a, c, w) = (app.clone(), call.clone(), who.clone());
        match answered(room, move || on_reader(&a, &c, &w, false)).await {
            Ok(Some(resp)) => return resp,
            Ok(None) => {}
            Err(e) => return failed(e),
        }
    }
    // One run at the writer for each client address at a time: the others from that address wait here, holding
    // nothing, so one client cannot fill the line at the one writer and keep everyone else's writes waiting.
    let turn = Turn::take(&app, &call.ip).await;
    let Some(room) = Room::take(&app) else { return said(503, BUSY) };
    answered(room, move || {
        // Its address's turn ends with the run, before the answer goes.
        let _turn = turn;
        // At the writer, in a batch with the runs that came while the writer was busy (`System::join`); `alone`:
        // in a batch of its own, committed as soon as it ends. Its answer, and how its batch ended.
        let at_writer = |call: Call, alone: bool| {
            // The engine made ready before the writer is taken, not while it is held: a second run of the same
            // task, a thread that has no engine yet.
            func::tidy();
            let may_join = !alone && app.fn_quick.lock().unwrap_or_else(|e| e.into_inner()).contains(&call.path);
            let conn = app.join(may_join);
            let held = std::time::Instant::now();
            let to_run = who.ready(&conn, Call { batch: conn.batch(), ..call.clone() });
            let mut ran = respond_as(&app, &conn, Mode::Live, to_run, &call.path, None);
            // Quick, and nothing a batch may not do: its next runs may join one. One stopped in its batch is run
            // again alone, and that run says which it is: stopped because its batch was old, it may be quick.
            if let Ran::Answered(_, Some(run)) = &ran {
                learn(&app.fn_quick, &call.path, held.elapsed() < QUICK && !run.1.alone);
            }
            // Only a run that may have written to the batch waits for it: one thrown away, on its way elsewhere,
            // refused at the door, or that did what a batch may not (its own database, a service, a password),
            // commits it at once.
            let (may_wait, signals) = match &mut ran {
                Ran::Answered(_, Some(run)) => (!alone && run.1.may_wait(), std::mem::take(&mut run.1.signals)),
                _ => (false, vec![]),
            };
            (ran, conn.finish(may_wait, signals))
        };
        let (mut ran, mut end) = at_writer(Call { rerun: true, ..call.clone() }, false);
        // What it read of its own database was changed by another run before it wrote: once more, from the start.
        if matches!(ran, Ran::Writes) {
            (ran, end) = at_writer(call.clone(), false);
        }
        // Stopped in its batch, or its batch undone by a statement of a run after it: once more, alone, which its
        // line in the function log says. Its second time is its last.
        let second = match (&ran, &end) {
            (Ran::Alone, _) => Some(func::CUT),
            (Ran::Answered(..), End::Undone) => Some(UNDONE),
            _ => None,
        };
        if let Some(why) = second {
            (ran, end) = at_writer(Call { second: Some(why), ..call.clone() }, true);
        }
        match (ran, end) {
            // What it signalled went out at the commit (`Joined::finish`).
            (Ran::Answered(resp, _), End::Kept) => resp,
            // A refusal or a failure claims nothing was kept: it stands. Its line in the function log was written in
            // its batch: when that was not kept, it is written again (one whose own statement undid its batch
            // wrote it alone, after). What it counted of wrong passwords went with the batch.
            (Ran::Answered(resp, run), end) if resp.0 >= 400 => {
                if let (Some(run), End::Lost(_) | End::Unknown(_) | End::Undone) = (run, &end) {
                    let (call, out) = *run;
                    func::record(&app.conn(), &call, &out);
                }
                resp
            }
            // Its batch's commit failed, or its batch was undone (again, or by its own run's last writes): nothing of
            // it is kept, and it is told so, here and in the function log.
            // A run that kept something in its own database committed its batch itself, after that: what it kept
            // there stays, and the log says so; the visitor is told it failed, as before batches.
            (Ran::Answered(_, run), end) => {
                // Not known only for a run whose records went there: one that wrote nothing there was undone here with
                // its batch, and nothing of it can come back. Its line says so, not the batch's words (which say not to
                // do it again).
                let (cause, unknown) = match &end {
                    End::Lost(e) => (format!("（{e}）"), false),
                    End::Unknown(e) if run.as_ref().is_some_and(|r| r.1.there) => (format!("（{e}）"), true),
                    End::Unknown(_) => (format!("（{NOT_THERE}）"), false),
                    _ => (String::new(), false),
                };
                let kept_own = run.as_ref().is_some_and(|r| r.1.kept_own);
                if let Some(run) = run {
                    let (call, out) = *run;
                    let why = match (unknown, kept_own) {
                        (true, _) => format!("{UNKNOWN}{cause}"),
                        (false, true) => format!("{}{cause}", func::OWN_KEPT),
                        (false, false) => format!("{NOT_KEPT}{cause}"),
                    };
                    let lost = func::Outcome { status: 500, error: Some(why), logs: out.logs, ms: out.ms, ..Default::default() };
                    func::record(&app.conn(), &call, &lost);
                }
                said(500, if unknown { func::UNSURE } else if kept_own { func::FAILED } else { NOT_KEPT })
            }
            // A run that calls a service (Outside services) stays on a reader while it waits, and moves to the
            // writer only when it starts to write: it is known to call a service first and write after.
            (Ran::Fetches, _) => {
                learn(&app.fn_writes, &call.path, false);
                learn(&app.fn_quick, &call.path, false);
                on_reader(&app, &call, &who, true).unwrap_or_else(|| said(500, func::FAILED))
            }
            (Ran::Writes | Ran::Alone, _) => said(500, func::FAILED),
        }
    })
    .await
    .unwrap_or_else(failed)
}

/// `work` on one of the server's threads for waiting, answered as soon as it is done. The thread then lets go of
/// what its run left in its engine and makes the next run's context ready (`func::tidy`): about as much work as a
/// small run itself, which the answer does not wait for. `room` is given back before the answer: a client that
/// asks again at once is not counted twice in its system's share of the threads, which is there for runs that wait,
/// and tidying never waits. An error when `work` panicked.
async fn answered<T: Send + 'static>(room: Room, work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (answer, got) = tokio::sync::oneshot::channel();
    let task = tokio::task::spawn_blocking(move || {
        let out = work();
        drop(room);
        let _ = answer.send(out);
        func::tidy();
    });
    match got.await {
        Ok(out) => Ok(out),
        // Nothing was sent: the task says why.
        Err(_) => Err(task.await.err().map_or_else(|| "没有回答".to_string(), |e| e.to_string())),
    }
}

/// What is learnt of the functions, by the address each was called at (`App::fn_writes`, `App::fn_quick`), for that
/// is all a request has before it has a connection. A function file answers every address under it, so the
/// addresses are the caller's to make up: past `LEARNT` of them, what was learnt is learnt again rather than kept
/// without end. Learning again costs a run on a reader first, or a commit of its own: never a wrong answer.
fn learn(what: &std::sync::Mutex<std::collections::HashSet<String>>, at: &str, yes: bool) {
    let mut set = what.lock().unwrap_or_else(|e| e.into_inner());
    // An address over 1 KB, which no real one is, is not learnt (its runs start on a reader, and commit alone): the
    // sets stay small however long the made-up ones are.
    if !yes || at.len() > 1024 {
        set.remove(at);
        return;
    }
    if set.len() >= LEARNT && !set.contains(at) {
        set.clear();
    }
    set.insert(at.to_string());
}

const LEARNT: usize = 10_000;

/// How long a function's run may hold the writer and still join a batch next time: a quick one's wait in a batch
/// is short.
const QUICK: std::time::Duration = std::time::Duration::from_millis(5);

/// What a run in a batch whose commit failed is told (the error itself goes to the function log).
/// Why a run that wrote nothing in the system's own database was not kept, its batch's commit there not known.
const NOT_THERE: &str = "同一批的运行在系统自己的数据库那边提交时没有等到回答；这次运行没有往那边写东西，这里撤回了，那边也没有它的东西";

pub const NOT_KEPT: &str = "这次的改动没有存下：和它一起提交的一批没能写进数据库。请再试一次。";

/// What the function log says of a run whose batch went to the system's own database and was perhaps kept there, not
/// here (`End::Unknown`).
const UNKNOWN: &str = "这一批运行交给了系统自己的数据库，那边可能已经存下，这里没有存下：harness 跟上那边以后这里就有，不要再做一次。";

/// What a run whose batch a later run's statement undid, or whose batch's writes to the system's own database did not
/// all go in (`owncoll::moved::Unkept::Again`), says before it is run again alone.
const UNDONE: &str = "这次运行所在的一批整个撤回了（后面一个运行出错的语句，或者写进系统自己的数据库时没有成功），单独重跑。";

/// A live run on a reader, answered; `None` when it asked to write and is to run again at the writer (its address
/// is then remembered as one that writes). With `at_once` it is not run again: it moves to the writer itself when
/// it first writes.
fn on_reader(app: &System, call: &Call, who: &Who, at_once: bool) -> Option<Said> {
    // Before a connection is taken, as at the writer.
    func::tidy();
    let ran = {
        let reader = app.read();
        let upgrade = |until| if reader.is_writer() { Some(None) } else { app.conn_until(until).map(Some) };
        let on = app.on_reader(&upgrade, at_once);
        respond_as(app, &reader, Mode::Live, who.ready(&reader, call.clone()), &call.path, Some(&on))
    };
    match ran {
        Ran::Answered(resp, logged) => {
            // The log is written at the writer, once the reader is given back.
            if let Some((call, out)) = logged.map(|b| *b).filter(|(_, out)| out.unrecorded()) {
                log_at_writer(app, &call, &out);
            }
            Some(resp)
        }
        Ran::Writes if !at_once => {
            learn(&app.fn_writes, &call.path, true);
            None
        }
        _ => Some(said(500, func::FAILED)),
    }
}

/// The line of a run on a reader, written to the function log before the run is answered. It goes in a batch
/// (`System::join`), as a run at the writer does: lines that come while the writer is busy share its one flush, and
/// with nothing else waiting the line is committed at once, as it always was. A batch that was not kept took the
/// line with it: written again, alone. So is the line of a run whose outcome is not known, which waits for nobody.
fn log_at_writer(app: &System, call: &Call, out: &func::Outcome) {
    if out.unsure.is_none() {
        let conn = app.join(true);
        func::record(&conn, call, out);
        if conn.finish(true, vec![]) == End::Kept {
            return;
        }
    }
    func::record(&app.conn(), call, out);
}

/// What a call is answered when its system holds its share of the server's threads already (`Room`).
pub(crate) const BUSY: &str = "这个系统现在太忙，请稍后再试。";

/// The most of the server's threads for waiting (tokio's blocking pool: 512, as `main` makes the runtime) one
/// system's function runs may hold at once, waiting for its connection or running. Past that its calls are
/// answered at once (`BUSY`), never queued: a system whose writer is held for long (its own code, slow on purpose
/// or not) would otherwise take every thread with its waiting callers, and every other system's requests would
/// wait behind them. A quarter: generous for one system, and three stuck at once still leave the others room.
/// It counts runs in flight, not stuck ones: a healthy system's burst of more than this many at once is answered
/// busy too, where it used to wait.
// ponytail: tokio's default pool written in, and four systems stuck at once still take every thread; read the
// pool's size from the runtime and take a share of what is free if systems get stuck together.
pub(crate) const SHARE: usize = 512 / 4;

/// One of the server's threads, held by one of a system's function runs (`SHARE`), or by one of its requests
/// waiting for a reader (`web::reading`); given back when dropped.
pub(crate) struct Room(Arc<System>);

impl Room {
    pub(crate) fn take(sys: &Arc<System>) -> Option<Room> {
        let held = sys.fns.running.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let room = Room(sys.clone());
        (held < SHARE).then_some(room)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        self.0.fns.running.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// A client address's turn to run a function at the writer (`App::fn_turns`), given back when dropped.
struct Turn {
    app: Arc<System>,
    client: String,
    _held: tokio::sync::OwnedMutexGuard<()>,
}

impl Turn {
    async fn take(app: &Arc<System>, client: &str) -> Turn {
        let line = app.fn_turns.lock().unwrap_or_else(|e| e.into_inner()).entry(client.to_string()).or_default().clone();
        Turn { app: app.clone(), client: client.to_string(), _held: line.lock_owned().await }
    }
}

impl Drop for Turn {
    /// An address nobody waits for any more is forgotten: the map holds one, this turn the other.
    fn drop(&mut self) {
        let mut turns = self.app.fn_turns.lock().unwrap_or_else(|e| e.into_inner());
        if turns.get(&self.client).is_some_and(|line| std::sync::Arc::strong_count(line) <= 2) {
            turns.remove(&self.client);
        }
    }
}

/// `call` with its member, and on a surface's own address the site's function when the surface has none at that path.
/// The member is looked up for the function that will run: the site's function knows the site's accounts on a
/// surface's address too, as it does at the site's own, and another surface's account is nobody to it.
fn ready(conn: &Connection, mut call: Call, token: Option<&str>, site_path: Option<&str>) -> Call {
    if let Some(site) = site_path.filter(|_| func::file_of(conn, Mode::Live, &call.path).is_none()) {
        call.path = site.to_string();
    }
    call.member = member(conn, token, &call.path);
    call
}

/// The logged-in member behind a cookie, while member login is live: an account of the surface whose accounts
/// the function at `path` takes, else nobody.
fn member(conn: &Connection, token: Option<&str>, path: &str) -> Option<Value> {
    token.filter(|_| crate::members::login_enabled(conn, false)).and_then(|t| crate::members::at(conn, t, path)).map(|m| crate::members::member_json(&m))
}
