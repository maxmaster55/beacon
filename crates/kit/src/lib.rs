//! What Hearth's servers share: the database, login, the job runner,
//! notifications and the plumbing around an axum server.

pub mod alerts;
pub mod auth;
pub mod db;
pub mod jobs;
pub mod notify;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static NAME: OnceLock<&'static str> = OnceLock::new();

/// Sets the program's name, used to prefix what it prints. Call it first.
pub fn init(name: &'static str) {
    let _ = NAME.set(name);
}

pub fn name() -> &'static str {
    NAME.get().copied().unwrap_or("server")
}

/// Prints one line to the console, prefixed with the program's name.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        eprintln!("{}: {}", $crate::name(), format!($($arg)*))
    };
}

pub fn die(message: impl std::fmt::Display) -> ! {
    log!("{message}");
    std::process::exit(2);
}

/// Seconds since 1970.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `~/.local/share/<app>`, or the same under `XDG_DATA_HOME`.
pub fn data_dir(app: &str) -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(app)
}

/// Headers every answer gets, unless its handler set them. The page and its
/// WebAssembly must come from one version: without `no-cache` a browser
/// keeps the old files for a while after an update. A cached file is still
/// not downloaded again, only asked about. The other two stop another
/// server's page, such as an app's on this machine, from showing this one
/// in a frame and catching its clicks.
async fn page_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::header::{CACHE_CONTROL, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS};
    let mut response = next.run(request).await;
    for (name, value) in [
        (CACHE_CONTROL, "no-cache"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (X_FRAME_OPTIONS, "SAMEORIGIN"),
    ] {
        response
            .headers_mut()
            .entry(name)
            .or_insert(axum::http::HeaderValue::from_static(value));
    }
    response
}

/// Serves `router` on `bind` until Ctrl+C.
pub async fn serve(router: axum::Router, bind: SocketAddr) {
    let listener = match tokio::net::TcpListener::bind(bind).await {
        Ok(listener) => listener,
        Err(e) => die(format!("cannot listen on {bind}: {e}")),
    };
    log!("open http://{bind}");
    let router = router.layer(axum::middleware::from_fn(page_headers));
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    let served = axum::serve(listener, service)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await;
    if let Err(e) = served {
        die(e);
    }
}
