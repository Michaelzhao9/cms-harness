//! cms-harness: one binary; its ledger and each system's data in SQLite files.
//!
//!   cms-harness                                         serve on 127.0.0.1 (one server to a SQLite data folder)
//!   cms-harness admin <email> [admin|editor]            create an admin or an editor, or reset its password
//!   cms-harness key <name> [write] [structure] [publish] print a new API key once
//!   cms-harness admin-origin <url|off>                  put the admin on its own address, or back on the site's
//!   cms-harness backup [file.zip]                       write the whole site (database and uploads) to a zip
//!   cms-harness restore <file.zip>                      replace the whole site with a backup (stop the server first)
//!   cms-harness export <dir>                            write the live site as static files (set HC_ORIGIN to its address)
//!   cms-harness take-out <system> [dir]                 take a system out to live on its own: front end, data, people, interface
//!   cms-harness version                                 print the version that runs here
//!   cms-harness rehearse <copy>                         what this version makes of a rehearsal's copy of the data (run by a rehearsal)
//!
//! Settings come from the environment: HC_PORT (4200), HC_DATA (data: the ledger is `ledger.db` in it, system
//! `site` `systems/site/data.db`), HC_DB (<HC_DATA>/harness.db: where an environment from before systems kept its
//! one database, converted at the first start of this version),
//! HC_HOST (127.0.0.1; 0.0.0.0 in a container), HC_ORIGIN (http://127.0.0.1:<port>), HC_SITE_NAME (CMS Harness),
//! HC_ADMIN_PASSWORD (for `admin`),
//! HC_TRUST_PROXY (set to 1 behind a reverse proxy so login rate limits use X-Forwarded-For),
//! HC_READERS (how many read-only database connections answer pages and API reads: one for each core, 8 at
//! most; 0 for none, and everything shares the one writer),
//! HC_ADMIN_ORIGIN (the admin's own origin, or `off`; overrides Settings → Address),
//! HC_END_SUBDOMAINS (1: every surface at its own subdomain, 0: under the site's address; overrides Settings → Address),
//! HC_SECRET_KEY (32 bytes, base64: what the secrets saved in settings are encrypted with; unset, `secret.key` in the data folder),
//! HC_TLS (`auto`: HTTPS by the program itself on HC_HTTPS_PORT 443 and HC_HTTP_PORT 80, certificates from Let's
//! Encrypt; HC_ACME_EMAIL for its notices, HC_ACME_DIRECTORY `staging` or another ACME server, HC_ACME_ROOT a root
//! to trust for it).

use cms_harness::web::address;
use cms_harness::{api, auth, backup, changes, rehearse, store, upgrade, App};

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "用法：
  cms-harness                                          启动服务
  cms-harness admin <邮箱> [admin|editor]              新建管理员（admin）或编辑（editor），或重置他的密码
  cms-harness key <名字> [write] [structure] [publish]  生成一把接口密钥（只显示一次）
  cms-harness admin-origin <网址|off>                  把后台放到自己的网址上；off 切回和网站同一个网址
  cms-harness backup [文件.zip] [系统]                 把整个环境（每个系统的数据库和上传的文件）备份成一个 zip；写了系统就只备份它
  cms-harness restore <文件.zip> [系统]                用备份替换整个环境；写了系统就只恢复它（先停掉正在运行的服务）
  cms-harness export <目录> [系统]                     把一个系统（不写是 site）的线上网站导出成静态文件（HC_ORIGIN 设成它要放的网址）
  cms-harness take-out <系统> [目录]                   把一个系统整个拿出去，独立运行：前端、数据、人员、接口说明，不带 harness 的任何东西
  cms-harness move-content <系统> [--back]             把一个系统的线上内容搬进它自己的数据库（SQLite、Postgres 或 MySQL），--back 搬回 harness；搬的时候网站上的写要等它，挑没人用的时候跑
  cms-harness version                                  打印在这里运行的版本";

fn env(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| default.to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // What Claude Code starts to reach the chat's tools (`claude_code`): a relay, not a command for people.
    if let [cmd, socket] = args.as_slice() {
        if cmd == "cc-bridge" {
            return if cms_harness::claude_code::bridge(socket).is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
        }
    }
    // Check the command before anything is created on disk.
    let known = match args.first().map(String::as_str) {
        None => true,
        Some("admin" | "key" | "admin-origin" | "restore" | "export" | "take-out" | "rehearse" | "move-content") => args.len() >= 2,
        Some("backup" | "version") => true,
        Some(_) => false,
    };
    if !known {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let port = env("HC_PORT", "4200");
    let data = PathBuf::from(env("HC_DATA", "data"));
    // A rehearsal asks this very program what it makes of a copy of the data, whichever version the data folder
    // names: answered before that is looked at, and without opening the environment. One line of JSON.
    if args.first().map(String::as_str) == Some("rehearse") {
        return match rehearse::on_copy(&data, &args[1]) {
            Ok(found) => {
                println!("{}", serde_json::to_string(&found).unwrap_or_default());
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::FAILURE
            }
        };
    }
    // Which version runs here is settled before anything of the environment is opened: the version the data
    // folder names takes this process's place, and every command runs as it too (`upgrade`).
    let trying = match upgrade::at_start(&data, args.is_empty()) {
        Ok(trying) => trying,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::FAILURE;
        }
    };
    if args.first().map(String::as_str) == Some("version") {
        println!("{}", upgrade::me());
        return ExitCode::SUCCESS;
    }
    // An environment that ran on Postgres cannot start here.
    if std::env::var("HC_DATABASE_URL").is_ok_and(|v| !v.trim().is_empty()) {
        eprintln!("cms-harness 不再支持 Postgres（设了 HC_DATABASE_URL）：请用原来的版本做一次备份，去掉 HC_DATABASE_URL，再用 cms-harness restore <备份.zip> 把它恢复进 SQLite 环境。");
        return ExitCode::FAILURE;
    }
    // Where an environment from before systems kept its one database.
    let file = PathBuf::from(env("HC_DB", &data.join("harness.db").to_string_lossy()));
    if let Err(e) = store::private_dir(&data) {
        eprintln!("无法创建数据目录 {}：{e}", data.display());
        return ExitCode::FAILURE;
    }
    // One server to a SQLite data folder: two would take turns at the file's one writer, each stalling the other.
    // Held until the process ends. The commands work beside a server.
    let _alone = if args.is_empty() {
        use std::fs::TryLockError;
        // A version handed the folder in another's place (`upgrade::run`) can find the lock still held for a moment
        // by the one before it: it waits for it a while, where a second server is refused at once.
        let (waits, started) = (upgrade::handed_over(), std::time::Instant::now());
        let held = loop {
            match std::fs::File::create(data.join("server.lock")).map_err(TryLockError::Error).and_then(|lock| lock.try_lock().map(|()| lock)) {
                Err(TryLockError::WouldBlock) if waits && started.elapsed() < std::time::Duration::from_secs(10) => std::thread::sleep(std::time::Duration::from_millis(20)),
                held => break held,
            }
        };
        match held {
            Ok(lock) => Some(lock),
            Err(TryLockError::WouldBlock) => {
                eprintln!("数据目录 {} 已经有另一个 cms-harness 服务在用：同一个 SQLite 数据目录只能开一个服务。先停掉那个服务，或者给这个服务换一个 HC_DATA。", data.display());
                return ExitCode::FAILURE;
            }
            Err(TryLockError::Error(e)) => {
                eprintln!("没能锁住数据目录 {}（{e}）：照常启动，但同一个目录上再开一个服务时发现不了。", data.display());
                None
            }
        }
    } else {
        None
    };
    // A version being switched to looks at the live pages of an environment from before systems before it converts
    // it (`store::convert_old`): when they do not pass, the version before it takes the database back as it was.
    let mut checked = false;
    if trying {
        if let Ok(Some(old)) = store::old_layout(&data, &file) {
            let looked = store::setup(old).map_err(|e| e.to_string()).and_then(|conn| rehearse::before_confirm(&conn, &data));
            if let Err(e) = looked {
                eprintln!("这个版本没有通过检查：{e}");
                eprintln!("{}", upgrade::give_up(&data, &e));
                return ExitCode::FAILURE;
            }
            checked = true;
        }
    }
    let environment = match store::open_environment(&data, &file) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("无法打开数据库 {}：{e}", data.display());
            // A version being switched to that cannot open the database hands back to the one before it.
            if trying {
                eprintln!("{}", upgrade::give_up(&data, &format!("打不开数据库：{e}")));
            }
            return ExitCode::FAILURE;
        }
    };
    let store::Environment { ledger, site: conn } = environment;

    match args.first().map(String::as_str) {
        None => {
            // A version being switched to has changed the structure by now (guarded, `store::setup`). It looks
            // at the live pages, and only when they pass is it the current version and are the doors opened;
            // otherwise the installed program takes this process back, and goes on to the version before.
            // ponytail: an environment converted from before systems that then fails `confirm` (its state file
            // cannot be written) hands back to a version that cannot read it; going back is by the backup taken
            // before the conversion. Undo the conversion here if that is ever seen.
            if trying {
                let looked = if checked { Ok(()) } else { rehearse::before_confirm(&conn, &data) };
                if let Err(e) = looked.and_then(|()| upgrade::confirm(&data)) {
                    eprintln!("这个版本没有通过检查：{e}");
                    drop(conn);
                    eprintln!("{}", upgrade::give_up(&data, &e));
                    return ExitCode::FAILURE;
                }
            }
            serve(ledger, conn, data, port, _alone.is_some())
        }
        Some("admin") => {
            let (Some(email), role) = (args.get(1), args.get(2).map(String::as_str).unwrap_or("admin")) else {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            };
            let chosen = std::env::var("HC_ADMIN_PASSWORD").ok().filter(|p| !p.is_empty());
            match auth::create_admin(&ledger, email, role, chosen.as_deref()) {
                Ok(password) if chosen.is_none() => {
                    // The role is said as the back office calls it; `builder`, its name from before, is still read.
                    let role = if auth::stored_role(role) == Some("editor") { "编辑" } else { "管理员" };
                    println!("{role} {email} 的密码：{password}");
                    println!("它只显示这一次，请马上保存。");
                    ExitCode::SUCCESS
                }
                Ok(_) => {
                    println!("管理员 {email}（{role}）已设置为 HC_ADMIN_PASSWORD 里的密码。");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("key") => {
            let Some(name) = args.get(1) else {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            };
            let mut scopes = vec![];
            for s in &args[2..] {
                match auth::Scope::parse(s) {
                    Some(scope) => scopes.push(scope),
                    None => {
                        eprintln!("不认识的权限“{s}”：可选 write、structure、publish（read 总是包含）。");
                        return ExitCode::from(2);
                    }
                }
            }
            match auth::create_key(&ledger, name, &scopes) {
                Ok(key) => {
                    println!("{key}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("admin-origin") => {
            let site = env("HC_ORIGIN", &format!("http://127.0.0.1:{port}"));
            let site = site.trim_end_matches('/');
            let chosen = match args[1].as_str() {
                "off" => None,
                url => match address::normalize(url) {
                    Some(o) => Some(o),
                    None => {
                        eprintln!("“{url}”不是一个网址：要形如 https://admin.example.com，不带路径；或者用 off 切回同一个网址。");
                        return ExitCode::from(2);
                    }
                },
            };
            if let Err(e) = address::save(&ledger, chosen.as_deref()) {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
            match chosen {
                None => println!("已切回同一个网址：后台在 {site}/admin。正在运行的服务马上生效。"),
                Some(o) => {
                    println!("已改为分开网址：后台在 {o}/admin，网站留在 {site}。正在运行的服务马上生效。");
                    println!("这里没有检查这个网址能不能访问到本服务：请确认域名解析和反向代理都已指向这里（原样带上 Host 头）。");
                }
            }
            if std::env::var("HC_ADMIN_ORIGIN").is_ok_and(|v| !v.trim().is_empty()) {
                println!("注意：环境变量 HC_ADMIN_ORIGIN 已设置，服务按它来，不看这里的设置。");
            }
            ExitCode::SUCCESS
        }
        Some("backup") => {
            let out = args.get(1).cloned().unwrap_or_else(|| {
                let date: String = conn.query_row("SELECT strftime('%Y%m%d-%H%M', 'now')", [], |r| r.get(0)).unwrap_or_default();
                format!("cms-harness-backup-{date}.zip")
            });
            let app = harness(ledger, conn, data, &port);
            // One system alone when one is named after the file.
            let one = match args.get(2) {
                Some(name) => match app.system(name) {
                    Some(sys) => Some(sys),
                    None => {
                        eprintln!("没有叫“{name}”的系统。");
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let file = match store::private_file(std::path::Path::new(&out)) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("无法写入 {out}：{e}");
                    return ExitCode::FAILURE;
                }
            };
            let made = match &one {
                Some(sys) => backup::export_system(&app, sys, file),
                None => backup::export_live(&app, file),
            };
            match made {
                Ok(()) => {
                    println!("已备份到 {out}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&out);
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("take-out") => {
            let app = harness(ledger, conn, data, &port);
            let named = args[1].as_str();
            let dir = PathBuf::from(args.get(2).cloned().unwrap_or_else(|| format!("{named}-taken-out")));
            let Some(sys) = app.system(named) else {
                eprintln!("没有叫“{named}”的系统。");
                return ExitCode::FAILURE;
            };
            match tokio::runtime::Runtime::new().map_err(|e| e.to_string()).and_then(|rt| rt.block_on(cms_harness::export::take_out(&app, &sys, &dir))) {
                Ok(t) => {
                    println!("系统 {named} 已经拿出到 {}：{} 个页面，{} 个文件，{} 张自己的数据表，{} 个集合，{} 个人员账号；INTERFACE.md 列了 {} 个它自己的后端地址、{} 个要换掉的 harness 服务。", dir.display(), t.site.pages, t.site.files, t.tables, t.collections, t.people, t.calls, t.harness);
                    if t.pending > 0 {
                        println!("{} 个改动还没发布，没有拿出来：拿出来的是线上的样子。", t.pending);
                    }
                    if !t.site.skipped.is_empty() {
                        println!("这些地址没有拿到页面或文件（括号里是状态码），README.md 里也写了：{}", cms_harness::export::said(&t.site.skipped, t.site.skipped_all));
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("move-content") => {
            let app = harness(ledger, conn, data, &port);
            let Some(sys) = app.system(&args[1]) else {
                eprintln!("没有叫“{}”的系统。", args[1]);
                return ExitCode::FAILURE;
            };
            let moved = match args.get(2).map(String::as_str) {
                Some("--back") => cms_harness::owncoll::moved::move_out(&sys),
                None => cms_harness::owncoll::moved::move_in(&sys),
                Some(other) => Err(format!("不认识 {other}：搬回用 --back。")),
            };
            match moved {
                Ok(said) => {
                    println!("{said}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("export") => {
            let app = harness(ledger, conn, data, &port);
            let dir = PathBuf::from(&args[1]);
            let named = args.get(2).map_or(cms_harness::systems::SITE, String::as_str);
            let Some(sys) = app.system(named) else {
                eprintln!("没有叫“{named}”的系统。");
                return ExitCode::FAILURE;
            };
            let done = tokio::runtime::Runtime::new().map_err(|e| e.to_string()).and_then(|rt| rt.block_on(cms_harness::export::export(&app, &sys, &dir)));
            match done {
                Ok(s) => {
                    println!("已导出到 {}：{} 个页面，{} 个文件，{} 个上传文件。", dir.display(), s.pages, s.files, s.uploads);
                    if !s.need_server.is_empty() {
                        println!("这些页面有表单或登录，那部分还要靠服务器：{}", cms_harness::export::said(&s.need_server, s.need_server_all));
                    }
                    if !s.skipped.is_empty() {
                        println!("这些地址没有拿到页面或文件，没有导出（括号里是状态码）：{}", cms_harness::export::said(&s.skipped, s.skipped_all));
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("restore") => {
            // Read from the file as it is unpacked, never whole.
            let archive = match std::fs::File::open(&args[1]) {
                Ok(f) => std::io::BufReader::new(f),
                Err(e) => {
                    eprintln!("无法读取 {}：{e}", args[1]);
                    return ExitCode::FAILURE;
                }
            };
            let app = harness(ledger, conn, data, &port);
            let restored = match args.get(2) {
                Some(name) => backup::restore_system_live(&app, name, archive),
                None => backup::restore_live(&app, archive),
            };
            match restored {
                Ok(saved) => {
                    println!("已从 {} 恢复。恢复前的数据另存在 {}。", args[1], saved.display());
                    println!("如果服务正在运行，请重启它。");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some(_) => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// The harness over what a command opened, with every system the ledger lists: for the commands that work on all
/// of them as the server does.
fn harness(ledger: cms_harness::db::Connection, conn: cms_harness::db::Connection, data: PathBuf, port: &str) -> cms_harness::Shared {
    let origin = env("HC_ORIGIN", &format!("http://127.0.0.1:{port}"));
    let app = App::new(ledger, conn, data, origin.trim_end_matches('/').to_string(), env("HC_SITE_NAME", "CMS Harness"));
    if let Err(e) = cms_harness::systems::open_all(&app) {
        eprintln!("{e}");
    }
    app
}

/// `alone`: it holds the data folder (`server.lock`).
fn serve(ledger: cms_harness::db::Connection, conn: cms_harness::db::Connection, data: PathBuf, port: String, alone: bool) -> ExitCode {
    if let Err(e) = changes::sync_all_indexes(&conn) {
        eprintln!("重建字段索引失败：{e}");
        return ExitCode::FAILURE;
    }
    let origin = env("HC_ORIGIN", &format!("http://127.0.0.1:{port}"));
    let admin_origin = match std::env::var("HC_ADMIN_ORIGIN").ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        None => None,
        Some(v) if v == "off" => Some(None),
        Some(v) => match address::normalize(&v) {
            Some(o) => Some(Some(o)),
            None => {
                eprintln!("HC_ADMIN_ORIGIN“{v}”不是一个网址：要形如 https://admin.example.com，不带路径；或者设成 off。");
                return ExitCode::FAILURE;
            }
        },
    };
    let app = App::new(ledger, conn, data, origin.trim_end_matches('/').to_string(), env("HC_SITE_NAME", "CMS Harness"));
    if let Some(o) = admin_origin {
        let _ = app.env_admin_origin.set(o);
    }
    // Every system the ledger lists, beside `site`.
    if let Err(e) = cms_harness::systems::open_all(&app) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    for line in cms_harness::blobs::start_lines(&app) {
        eprintln!("{line}");
    }
    if alone {
        cms_harness::systems::starting(&app);
    } else {
        // Another server may share the folder: its files are left where they are, and the commits are looked for
        // all the same (`System::settle_soon`), or none of a stop before this start would ever be found.
        for sys in app.systems() {
            sys.settle_soon();
        }
    }
    match std::env::var("HC_END_SUBDOMAINS").ok().as_deref().map(str::trim) {
        None | Some("") => {}
        Some("1" | "on") => drop(app.env_end_subdomains.set(true)),
        Some("0" | "off") => drop(app.env_end_subdomains.set(false)),
        Some(v) => {
            eprintln!("HC_END_SUBDOMAINS“{v}”要是 1（每个端用自己的子域名）或 0（端放在网站的路径下）。");
            return ExitCode::FAILURE;
        }
    }
    if let Ok(n) = std::env::var("HC_READERS") {
        match n.trim().parse::<usize>() {
            Ok(n) if n <= 64 => app.systems().iter().for_each(|s| s.set_readers(n)),
            _ => {
                eprintln!("HC_READERS“{n}”要是 0 到 64 的整数：读连接的个数，0 是不用读连接。");
                return ExitCode::FAILURE;
            }
        }
    }
    if let Some(env) = cms_harness::llm::Settings::from_env() {
        let _ = app.env_model.set(env);
    }
    for sys in app.systems().into_iter().filter(|s| s.name != cms_harness::systems::SITE) {
        if let Err(e) = changes::sync_all_indexes(&sys.conn()) {
            eprintln!("系统“{}”重建字段索引失败：{e}", sys.name);
        }
    }
    // Keys of services sealed by an older version are bound to the host they go to (`services::bind_keys`).
    for sys in app.systems() {
        if let Err(e) = cms_harness::services::bind_keys(&sys.conn(), &app.data_dir, None) {
            eprintln!("系统“{}”外部服务的密钥没有绑定到主机上：{e}", sys.name);
        }
    }
    let model = cms_harness::llm::effective(&app.ledger().conn());
    // A saved key that does not open here is said at start, not left to look like a model without a key.
    let sealed = "SELECT api_key_sealed IS NOT NULL FROM llm_settings WHERE id = 1";
    if model.as_ref().is_some_and(|s| s.api_key.is_none()) && app.ledger().conn().query_row(sealed, [], |r| r.get::<_, bool>(0)).unwrap_or(false) {
        eprintln!("对话模型的密钥{}请到后台的设置里把密钥重新填一遍。", cms_harness::services::LOST);
    }
    if let Some(settings) = model {
        app.set_model(settings.client(&app.data_dir));
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("无法启动运行时：{e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        // Scheduled publishes: checked every 20 seconds.
        let ticker = app.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(20));
            loop {
                tick.tick().await;
                let a = ticker.clone();
                let ran = tokio::task::spawn_blocking(move || {
                    // Every system, one after another.
                    for sys in a.systems() {
                        // Members' files no live record has held for a day go too.
                        if let Err(e) = cms_harness::media::sweep(&sys) {
                            eprintln!("系统“{}”清理会员文件出错：{e}", sys.name);
                        }
                        // Site files' bytes no row has named for a month, and uploads left unfinished for a day.
                        if let Err(e) = cms_harness::blobs::sweep(&sys) {
                            eprintln!("系统“{}”清理站点文件出错：{e}", sys.name);
                        }
                        // Changes older than a week are forgotten.
                        if let Err(e) = cms_harness::feed::prune(&sys.conn()) {
                            eprintln!("系统“{}”清理变化记录出错：{e}", sys.name);
                        }
                        sys.settle_when_due();
                        // A look whether another program wrote in the system's own database (`System::read`), which
                        // has data.db catch up in the background, for a site no one reads: its writes wait for that.
                        drop(sys.read());
                        // The system's writer first, then the ledger (`App::ledger`).
                        let conn = sys.conn();
                        if let Err(e) = cms_harness::schedule::run_due(&a.ledger().read(), &conn) {
                            eprintln!("系统“{}”定时发布出错：{e}", sys.name);
                        }
                    }
                })
                .await;
                if let Err(e) = ran {
                    eprintln!("定时发布出错：{e}");
                }
            }
        });
        // Notifications: what waits to be sent goes out every few seconds.
        tokio::spawn(cms_harness::hooks::run(app.clone()));
        // Timers: live ones that are due, looked for every half minute.
        tokio::spawn(cms_harness::timers::run(app.clone()));
        // What functions keep going between their runs: waits on outside services, members' assistants.
        tokio::spawn(cms_harness::relay::run(app.clone()));
        tokio::spawn(cms_harness::routines::run(app.clone()));
        // The machine and the surfaces' names, for the page that shows what the server is doing.
        tokio::spawn(cms_harness::ops::run(app.clone()));
        // Releases: the download sources are asked once a day which one is the newest.
        tokio::spawn(cms_harness::release::run(app.clone()));
        cms_harness::channels::link::start_all(&app);
        let tls = match cms_harness::tls::Settings::from_env() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        };
        // Stop on Ctrl-C, or on SIGTERM from a process manager such as systemd.
        let stop = async {
            #[cfg(unix)]
            {
                let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = async { match term.as_mut() { Some(t) => { t.recv().await; } None => std::future::pending::<()>().await } } => {}
                }
            }
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;
        };
        // HTTPS by itself (HC_TLS=auto): it faces the internet on 443 and 80, and gets its certificates.
        if let Some(settings) = tls {
            if !app.origin.starts_with("https://") {
                eprintln!("HC_TLS=auto 时 HC_ORIGIN 要是 https:// 开头的网址（比如 https://example.com），现在是 {}。", app.origin);
                return ExitCode::FAILURE;
            }
            let host = env("HC_HOST", "0.0.0.0");
            let (https, http) = (format!("{host}:{}", env("HC_HTTPS_PORT", "443")), format!("{host}:{}", env("HC_HTTP_PORT", "80")));
            let (a, b) = (tokio::net::TcpListener::bind(&https).await, tokio::net::TcpListener::bind(&http).await);
            let (Ok(a), Ok(b)) = (a, b) else {
                eprintln!("无法监听 {https} 和 {http}：要用 1024 以下的端口，程序得有这个权限（比如 Linux 上 setcap cap_net_bind_service=+ep，或者在 Docker 里运行）。");
                return ExitCode::FAILURE;
            };
            let certs = std::sync::Arc::new(cms_harness::tls::Certs::new(settings, &app.data_dir));
            println!("cms-harness 已启动：{}（HTTPS 在 {https}，HTTP 在 {http}，证书自动申请）", app.origin);
            return match cms_harness::tls::serve(app.clone(), api::router(app), certs, a, b, stop).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("服务出错：{e}");
                    ExitCode::FAILURE
                }
            };
        }
        // Loopback by default, behind a reverse proxy; HC_HOST=0.0.0.0 in a container.
        let addr = format!("{}:{port}", env("HC_HOST", "127.0.0.1"));
        let listener = match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("无法监听 {addr}：{e}");
                return ExitCode::FAILURE;
            }
        };
        println!("cms-harness 已启动：http://{addr}");
        cms_harness::serve::serve(listener, api::router(app), None, stop).await;
        ExitCode::SUCCESS
    })
}
