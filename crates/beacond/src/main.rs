//! `beacond` turns a Linux box into a home router and serves the page that
//! manages it.
//!
//! Settings are edited as a draft, rendered into nftables rules,
//! systemd-networkd units and settings for dnsmasq and hostapd, and applied
//! with a countdown that undoes them unless they are kept.

mod blocklist;
mod budget;
mod config_file;
mod db;
mod demo;
mod devices;
mod disguise;
mod dnslog;
mod keys;
mod observe;
mod ops;
mod provider;
mod render;
mod shape;
mod stage;
mod system;
mod tunnel;
mod update;
mod usage;
mod validate;
mod watch;
mod wrap;
mod ws;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::routing::get;
use axum::Router;
use beacon_kit::alerts::Alerts;
use beacon_kit::jobs::Jobs;
use beacon_kit::{auth, die, notify};
use beacon_proto::net::{ServerMsg, Snapshot};
use beacon_proto::{Event, Level};
use tokio::sync::{broadcast, watch as watch_channel};
use tower_http::services::ServeDir;

use db::{Db, Store};
use system::System;

/// How many events a newly connected browser is shown.
const EVENT_BACKLOG: usize = 40;
pub const NOTIFY_KEY: &str = "notify_url";
/// Where the problems that are current, and what was dismissed, are kept.
const ALERTS_KEY: &str = "alerts";

pub struct Shared {
    pub snapshot: watch_channel::Sender<Snapshot>,
    /// Messages for every open browser: events, job output, the draft.
    pub wire: broadcast::Sender<ServerMsg>,
    pub db: Arc<Db>,
    pub auth: Arc<auth::Auth>,
    pub system: System,
    pub jobs: Jobs,
    pub alerts: Alerts,
    pub stage: Mutex<stage::Stage>,
    /// Held while the system is being changed, so applies do not overlap.
    pub applying: tokio::sync::Mutex<()>,
    pub registry: Mutex<devices::Registry>,
    /// What the line and each device used. Taken after `registry` when both are needed.
    pub usage: Mutex<usage::Usage>,
    /// The provider's figure for the data budget, while one is in use.
    pub reading: Mutex<Option<budget::Figure>>,
    /// Beacon's own login to the provider, for that figure.
    pub login: provider::Login,
    pub dns: Mutex<dnslog::DnsLog>,
    pub line: Mutex<watch::Line>,
    /// The devices last given to the firewall as paused and slowed; `None`
    /// forces a resend, which every reload of the rules needs.
    pub enforced_sent: Mutex<Option<render::Enforced>>,
    pub tunnel: Mutex<tunnel::Health>,
    /// Held while a remote server is being tried out.
    pub testing: tokio::sync::Mutex<()>,
    pub lists_changed: tokio::sync::Notify,
    pub updates: update::Updates,
    /// Generated files, leases and the DNS log.
    pub run: PathBuf,
    /// Optional file kept in sync with confirmed UI/headless settings.
    pub config_file: Option<PathBuf>,
    /// The last copy of each blocklist, kept over a restart.
    pub lists: PathBuf,
}

impl Shared {
    /// Records something that happened and tells every browser.
    pub fn emit(&self, text: impl Into<String>) {
        let event = Event {
            time: beacon_kit::now(),
            app: None,
            text: text.into(),
        };
        self.db.add_event(&event);
        // No receivers just means no browser is open.
        let _ = self.wire.send(ServerMsg::Event(event));
    }

    /// Pushes a notification in the background, if an address is set.
    pub fn notify(&self, title: &str, text: &str, level: Level) {
        let Some(url) = self.db.get(NOTIFY_KEY).filter(|url| !url.is_empty()) else {
            return;
        };
        let (title, text) = (title.to_owned(), text.to_owned());
        tokio::task::spawn_blocking(move || {
            if let Err(message) = notify::send(&url, &title, &text, level) {
                beacon_kit::log!("{message}");
            }
        });
    }
}

struct Args {
    bind: SocketAddr,
    web: PathBuf,
    data: Option<PathBuf>,
    demo: bool,
    /// Print the files the saved settings turn into, and exit.
    render: Option<PathBuf>,
    /// Settings to render instead of the saved ones.
    config: Option<PathBuf>,
    check: bool,
    export: Option<PathBuf>,
}

const HELP: &str = "\
beacond [options]

  --bind ADDR    address to listen on (default 127.0.0.1:8788)
  --web DIR      folder holding index.html and pkg/ (default ./web)
  --data DIR     where Beacon keeps its database and generated files
                 (default /var/lib/beacon as root, else ~/.local/share/beacon)
  --demo         simulate a home network; nothing real is touched
  --render DIR   write the files the saved settings turn into to DIR, and exit
  --config FILE  read settings from a JSON file; changed settings await Keep
                 or SIGUSR1 for 60 seconds, otherwise they roll back
  --check-config FILE  validate a JSON settings file without applying it
  --export-config FILE export the kept settings as private JSON, then exit
  --version      print the version, and exit

Changing the network needs root. Without it, beacond shows the network
but applies nothing.";

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        bind: "127.0.0.1:8788".parse().unwrap(),
        web: PathBuf::from("web"),
        data: None,
        demo: false,
        render: None,
        config: None,
        check: false,
        export: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |what: &str| it.next().ok_or(format!("{arg} needs {what}"));
        match arg.as_str() {
            "--bind" => {
                let text = value("an address, like 0.0.0.0:8788")?;
                args.bind = text.parse().map_err(|e| format!("--bind {text}: {e}"))?;
            }
            "--web" => args.web = value("a folder")?.into(),
            "--data" => args.data = Some(value("a folder")?.into()),
            "--render" => args.render = Some(value("a folder")?.into()),
            "--config" => args.config = Some(value("a file")?.into()),
            "--check-config" => {
                args.config = Some(value("a file")?.into());
                args.check = true;
            }
            "--export-config" => args.export = Some(value("a file")?.into()),
            "--demo" => args.demo = true,
            "--version" => {
                println!("beacond {}", update::current());
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}; try --help")),
        }
    }
    Ok(args)
}

/// Writes every generated file for `config` into `dir`, for inspection.
fn render_to(
    config: &beacon_proto::net::Config,
    run: &std::path::Path,
    dir: &std::path::Path,
) -> Result<usize, String> {
    let mut rendered = render::all(config, run);
    if let Some(mac) = system::read_bridge_mac(beacon_proto::net::LAN_BRIDGE) {
        rendered.nftables.push_str(&render::bridge_nat(config, &mac));
    }
    let mut files = vec![
        ("beacon.nft".to_owned(), rendered.nftables),
        ("meter.nft".to_owned(), rendered.meter),
        ("docker.nft".to_owned(), rendered.docker),
        ("dnsmasq.conf".to_owned(), rendered.dnsmasq),
    ];
    if let Some(text) = rendered.hostapd {
        files.push(("hostapd.conf".to_owned(), text));
    }
    if let Some(text) = rendered.pppd {
        files.push(("pppd.conf".to_owned(), text));
    }
    if let Some(text) = rendered.tunnel {
        files.push(("sing-box.json".to_owned(), text));
    }
    files.extend(rendered.networkd);
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    for (name, text) in &files {
        std::fs::write(dir.join(name), text).map_err(|e| format!("cannot write {name}: {e}"))?;
    }
    Ok(files.len())
}

#[tokio::main]
async fn main() {
    beacon_kit::init("beacond");
    let args = parse_args().unwrap_or_else(|message| die(message));
    let mut config_path = args.config.clone();
    if config_path.is_none() && args.data.is_none() && !args.demo && !args.check && args.render.is_none() && args.export.is_none() && system::is_root() {
        let default_cfg = PathBuf::from("/etc/beacon/config.json");
        if default_cfg.exists() {
            config_path = Some(default_cfg);
        }
    }
    let file_config = config_path
        .as_ref()
        .map(|path| config_file::read(path).unwrap_or_else(|message| die(message)));
    if args.check {
        println!("Configuration is valid; no network changes applied.");
        return;
    }
    let data = args.data.clone().unwrap_or_else(|| {
        if !args.demo && system::is_root() {
            PathBuf::from("/var/lib/beacon")
        } else {
            beacon_kit::data_dir("beacon")
        }
    });
    // The demo keeps its own database: pretend devices are not real history.
    let data = if args.demo { data.join("demo") } else { data };
    let run = data.join("run");
    if let Err(e) = std::fs::create_dir_all(&run) {
        die(format!("cannot create {}: {e}", run.display()));
    }
    let db = Arc::new(
        Db::open(&data.join("beacon.db"), db::MIGRATIONS).unwrap_or_else(|message| die(message)),
    );
    let stage = stage::Stage::load(&db, args.demo);
    if args.demo {
        demo::seed_usage(&db, &stage.applied, chrono::Local::now().date_naive());
    }
    if let Some(path) = &args.export {
        config_file::write(path, stage.kept()).unwrap_or_else(|message| die(message));
        println!("Exported kept settings to {}.", path.display());
        return;
    }
    if config_path.is_none() && args.data.is_none() && !args.demo && args.render.is_none() && system::is_root() {
        let default_cfg = PathBuf::from("/etc/beacon/config.json");
        if let Some(parent) = default_cfg.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if config_file::write(&default_cfg, stage.kept()).is_ok() {
            config_path = Some(default_cfg);
        }
    }

    if let Some(dir) = &args.render {
        let config = match &args.config {
            Some(file) => std::fs::read_to_string(file)
                .map_err(|e| format!("cannot read {}: {e}", file.display()))
                .and_then(|json| {
                    serde_json::from_str(&json).map_err(|e| format!("{}: {e}", file.display()))
                })
                .and_then(validate::check)
                .unwrap_or_else(|message| die(message)),
            None => stage.applied.clone(),
        };
        match render_to(&config, &run, dir) {
            Ok(count) => {
                println!("Wrote {count} files to {}.", dir.display());
                return;
            }
            Err(message) => die(message),
        }
    }
    if !args.web.join("index.html").is_file() {
        die(format!(
            "no index.html in {}; pass --web or run from the project root",
            args.web.display()
        ));
    }

    let system = if args.demo {
        System::Demo(demo::Demo::new())
    } else {
        let real = system::Real::new(run.clone());
        if !real.is_root() {
            beacon_kit::log!("not running as root: the network is shown but cannot be changed.");
        }
        System::Real(real)
    };
    let auth = Arc::new(auth::Auth::new(db.clone(), "beacon_session"));
    if !auth.has_password() {
        beacon_kit::log!(
            "no password is set yet. Open the page to set one. From another machine you will be asked for this setup code: {}",
            auth.setup_code()
        );
    }

    let (snapshot, _) = watch_channel::channel(Snapshot::default());
    let (wire, _) = broadcast::channel(256);
    let reading = budget::load(&db);
    let alerts = {
        let stored = db.get(ALERTS_KEY);
        let db = db.clone();
        Alerts::new(stored, move |known| {
            db.set(ALERTS_KEY, known);
        })
    };
    let stay = if system.is_demo() { 0 } else { watch::JOINED_SECS };
    let vendors = devices::Vendors::load(&data.join("oui.txt"));
    let registry = devices::Registry::new(db.devices(), vendors, stay);
    let shared = Arc::new(Shared {
        snapshot,
        jobs: {
            let wire = wire.clone();
            Jobs::new(move |id, title, state, line| {
                let _ = wire.send(ServerMsg::Job {
                    id,
                    title,
                    state,
                    line,
                });
            })
        },
        wire,
        db,
        auth,
        system,
        alerts,
        stage: Mutex::new(stage),
        applying: tokio::sync::Mutex::new(()),
        registry: Mutex::new(registry),
        usage: Mutex::default(),
        reading: Mutex::new(reading),
        login: provider::Login::default(),
        dns: Mutex::default(),
        line: Mutex::default(),
        enforced_sent: Mutex::new(None),
        tunnel: Mutex::default(),
        testing: tokio::sync::Mutex::default(),
        lists_changed: tokio::sync::Notify::new(),
        updates: update::Updates::new(&data, &args.web),
        run,
        config_file: config_path,
        lists: data.join("lists"),
    });

    // Register before announcing an apply, so a fast headless confirmation
    // cannot arrive before SIGUSR1 has a handler.
    let confirm_signal =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1());
    stage::reapply(&shared).await;
    if let Some(config) = file_config {
        let changed = shared.stage.lock().unwrap().applied != config;
        if changed {
            if let Err(message) = stage::set_draft(&shared, config) {
                die(message);
            }
            match stage::apply(&shared).await {
                Ok(()) => beacon_kit::log!("File settings applied temporarily. Send SIGUSR1 (systemctl reload beacon) or press Keep to confirm."),
                Err(message) => {
                    let kept = shared.stage.lock().unwrap().kept().clone();
                    if let Some(path) = &shared.config_file { let _ = config_file::write(path, &kept); }
                    beacon_kit::log!("File settings were rejected: {message}");
                }
            }
        }
    }
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            let Ok(mut signal) = confirm_signal else {
                return;
            };
            while signal.recv().await.is_some() {
                // One lock: taking it twice in one expression waits on itself for ever.
                let has_pending = {
                    let stage = shared.stage.lock().unwrap();
                    stage.kept() != &stage.applied
                };
                if has_pending {
                    if let Err(message) = stage::keep(&shared).await {
                        beacon_kit::log!("Headless confirmation: {message}");
                    }
                } else if let Some(path) = &shared.config_file {
                    match config_file::read(path) {
                        Ok(config) => {
                            let changed = shared.stage.lock().unwrap().applied != config;
                            if changed {
                                if let Err(e) = stage::set_draft(&shared, config) {
                                    beacon_kit::log!("Reload rejected: {e}");
                                    continue;
                                }
                                match stage::apply(&shared).await {
                                    Ok(()) => beacon_kit::log!("Reloaded {} temporarily. Send SIGUSR1 again within 60s or press Keep to confirm.", path.display()),
                                    Err(e) => beacon_kit::log!("Reload failed: {e}"),
                                }
                            } else if let Err(message) = stage::keep(&shared).await {
                                beacon_kit::log!("Headless confirmation: {message}");
                            }
                        }
                        Err(e) => beacon_kit::log!("Reload error: {e}"),
                    }
                }
            }
        });
    }
    tokio::spawn(watch::observe_loop(shared.clone()));
    tokio::spawn(watch::latency_loop(shared.clone()));
    tokio::spawn(watch::tunnel_loop(shared.clone()));
    tokio::spawn(watch::lists_loop(shared.clone()));
    tokio::spawn(watch::ddns_loop(shared.clone()));
    tokio::spawn(provider::login_loop(shared.clone()));
    tokio::spawn(update::check_loop(shared.clone()));

    let router = Router::new()
        .route("/ws", get(ws::upgrade))
        .fallback_service(ServeDir::new(&args.web))
        .with_state(shared.clone())
        .merge(shared.auth.routes());
    beacon_kit::serve(router, args.bind).await;
}
