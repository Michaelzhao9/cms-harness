//! WeChat sign-ins under way: the QR code to scan, where the scan stands, and the connection kept at the end.
//! One per admin of an environment (the newest replaces the last); the Settings page and the chat both show it.
//! A member of a surface signs in the same way for their own assistant (`Owner::Member`): the surface's page
//! shows it, and the connection kept at the end is that member's (`assistant::weixin`).

use super::link::{self, Kind, Owner};
use super::weixin;
use crate::{App, Shared};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// A sign-in nobody finished within this long is given up, as the reference clients do.
const SIGN_IN_FOR: Duration = Duration::from_secs(8 * 60);

struct Pending {
    /// What the QR code says, for a page that draws its own.
    show: String,
    /// The QR code to scan, drawn.
    svg: String,
    /// `wait`, `scanned`, `digits` (the phone shows digits to type here), `done` or `failed`.
    stage: &'static str,
    note: String,
    /// Digits the admin typed, for the next ask.
    pin: Option<String>,
    /// Moves whenever something a page shows changes.
    rev: u64,
    began: Instant,
}

/// Which environment (several can live in one process) and whose sign-in.
type Who = (usize, Owner);

static PENDING: LazyLock<Mutex<HashMap<Who, Arc<Mutex<Pending>>>>> = LazyLock::new(Mutex::default);

fn who(app: &App, admin: &Owner) -> Who {
    (app as *const App as usize, admin.clone())
}

fn pending(app: &App, admin: &Owner) -> Option<Arc<Mutex<Pending>>> {
    let mut all = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|_, p| p.lock().unwrap_or_else(|e| e.into_inner()).began.elapsed() < SIGN_IN_FOR * 2);
    all.get(&who(app, admin)).cloned()
}

fn set(p: &Mutex<Pending>, stage: &'static str, note: &str) {
    let mut p = p.lock().unwrap_or_else(|e| e.into_inner());
    (p.stage, p.note, p.rev) = (stage, note.to_string(), p.rev + 1);
}

/// Asks WeChat for a QR code and starts following the sign-in for `admin` (an admin, or a member of a surface).
pub async fn begin(app: &Shared, admin: Owner) -> Result<(), String> {
    let login = weixin::Login::start().await?;
    let svg = super::qr_svg(&login.show)?;
    let stamp = match &admin {
        Owner::Admin(_) => stamp(&app.ledger().read(), &admin),
        Owner::Member(sys, _) => stamp(&app.system(sys).ok_or("这个系统已经不在了。")?.read(), &admin),
    };
    let p = Arc::new(Mutex::new(Pending { show: login.show.clone(), svg, stage: "wait", note: String::new(), pin: None, rev: 1, began: Instant::now() }));
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).insert(who(app, &admin), p.clone());
    tokio::spawn(follow(app.clone(), admin, p, login, stamp));
    Ok(())
}

/// What an account is known by at this moment: gone with the account, different after a new password. A member's
/// is gone as well once they are turned off.
pub(crate) fn stamp(conn: &crate::db::Connection, owner: &Owner) -> Option<String> {
    use crate::db::OptionalExtension;
    // `conn` is the ledger for an admin, the member's system for a member.
    let (sql, id) = match owner {
        Owner::Admin(id) => ("SELECT password_hash FROM admins WHERE id = ?1", *id),
        Owner::Member(_, id) => ("SELECT password_hash FROM members WHERE id = ?1 AND status = 'active'", *id),
    };
    conn.query_row(sql, [id], |r| r.get(0)).optional().ok().flatten()
}

/// The admin's sign-in as a page shows it: the drawn code, the stage and what went wrong.
pub fn shown(app: &App, admin: &Owner) -> Option<Value> {
    pending(app, admin).map(|p| {
        let p = p.lock().unwrap_or_else(|e| e.into_inner());
        json!({ "qr": p.show, "svg": p.svg, "stage": p.stage, "note": p.note, "waiting": !matches!(p.stage, "done" | "failed") })
    })
}

/// A number that moves whenever `shown` would change; 0 with no sign-in.
pub fn rev(app: &App, admin: &Owner) -> u64 {
    pending(app, admin).map_or(0, |p| p.lock().unwrap_or_else(|e| e.into_inner()).rev)
}

/// The digits the phone shows, for the next ask. False with no sign-in under way.
pub fn pin(app: &App, admin: &Owner, digits: String) -> bool {
    pending(app, admin).is_some_and(|p| {
        let mut p = p.lock().unwrap_or_else(|e| e.into_inner());
        (p.pin, p.stage, p.rev) = (Some(digits), "scanned", p.rev + 1);
        true
    })
}

/// Puts the admin's sign-in away, finished or not.
pub fn dismiss(app: &App, admin: &Owner) {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).remove(&who(app, admin));
}

/// Follows a sign-in to its end: asks how the scan is going, passes on digits the admin typed, and keeps the
/// connection once the phone confirms.
async fn follow(app: Shared, admin: Owner, p: Arc<Mutex<Pending>>, mut login: weixin::Login, began_as: Option<String>) {
    let began = Instant::now();
    // Put away, or replaced by a newer one: nobody is looking at this one any more.
    let dropped = |p: &Arc<Mutex<Pending>>| !pending(&app, &admin).is_some_and(|now| Arc::ptr_eq(&now, p));
    loop {
        if dropped(&p) {
            return;
        }
        if began.elapsed() > SIGN_IN_FOR {
            return set(&p, "failed", "等得太久了，这次没有连上。要连的话请重新点一次「连接微信」。");
        }
        if let Some(pin) = p.lock().unwrap_or_else(|e| e.into_inner()).pin.take() {
            login.pin(&pin);
        }
        match login.poll().await {
            Ok(weixin::Scan::Waiting) => {}
            Ok(weixin::Scan::Scanned) => set(&p, "scanned", ""),
            Ok(weixin::Scan::NeedsDigits) => {
                set(&p, "digits", "");
                // Nothing to ask the service until the admin has typed them.
                while p.lock().unwrap_or_else(|e| e.into_inner()).pin.is_none() && began.elapsed() < SIGN_IN_FOR && !dropped(&p) {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                continue;
            }
            Ok(weixin::Scan::NewCode) => match super::qr_svg(&login.show) {
                Ok(svg) => {
                    let mut p = p.lock().unwrap_or_else(|e| e.into_inner());
                    (p.svg, p.stage, p.rev) = (svg, "wait", p.rev + 1);
                    p.show = login.show.clone();
                }
                Err(e) => return set(&p, "failed", &e),
            },
            Ok(weixin::Scan::Confirmed(account)) => {
                // Confirmed on the phone after the admin put the card away: they said no, so nothing is kept.
                if dropped(&p) {
                    return;
                }
                let secret = json!({ "token": account.token, "bot_id": account.bot_id, "base_url": account.base_url, "cursor": "" });
                let (a, peer, owner) = (app.clone(), account.user_id.clone(), admin.clone());
                // A sign-in begun before the account was removed or given a new password is not finished after
                // it: whoever began it may be the one the new password was meant to keep out.
                let made = tokio::task::spawn_blocking(move || {
                    let changed = |conn: &crate::db::Connection| began_as.is_none() || stamp(conn, &owner) != began_as;
                    let refused = "这个账号的密码在扫码期间改过了，或者账号已经不在了，所以没有连接。请重新点一次「连接微信」。".to_string();
                    // Checked and kept on the one writer: of the account's own database, the ledger's for an admin.
                    match &owner {
                        Owner::Admin(id) => {
                            let ledger = a.ledger().conn();
                            if changed(&ledger) { Err(refused) } else { link::create(&ledger, Kind::Weixin, *id, &peer, &secret) }
                        }
                        Owner::Member(sys, id) => {
                            let Some(sys) = a.system(sys) else { return Err(refused) };
                            let conn = sys.conn();
                            if changed(&conn) { Err(refused) } else { crate::assistant::weixin::keep(&a, &sys.name, &conn, *id, &peer, secret) }
                        }
                    }
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                return match made {
                    Ok(id) => {
                        match &admin {
                            Owner::Admin(_) => link::start(&app, id),
                            Owner::Member(sys, _) => crate::assistant::weixin::start(&app, sys, id),
                        }
                        set(&p, "done", "");
                    }
                    Err(e) => set(&p, "failed", &e),
                };
            }
            Ok(weixin::Scan::AlreadyBound) => return set(&p, "failed", "这个微信机器人已经连在这里了。"),
            Ok(weixin::Scan::GaveUp) => return set(&p, "failed", "二维码过期了好几次，或者数字输错太多次。请过一会儿重新点「连接微信」。"),
            Err(e) => return set(&p, "failed", &e),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
