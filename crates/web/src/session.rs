//! Who is looking: the session check that decides between the app, the
//! login screen and the first-run screen; logging in and out; and changing
//! the password.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

use crate::net::api;
use crate::store::{Phase, Store};

/// Asks the server who we are, then shows the app, the login screen or the
/// first-run screen. Also runs after the socket drops, because an expired
/// session looks the same as a lost connection from the socket's side.
pub fn boot(store: Store) {
    spawn_local(async move {
        match api("GET", "/api/session", None).await {
            Ok((200, session)) if session["authed"] == true => {
                store.phase.set(Phase::App);
                store.connect();
            }
            Ok((200, session)) => store.phase.set(Phase::Gate {
                setup: session["setup"] == true,
                needs_code: session["needs_code"] == true,
            }),
            _ => {
                // No answer: show the app with its "can't reach" story and keep trying.
                store.phase.set(Phase::App);
                store.set_online(false);
                store.retry_later();
            }
        }
    });
}

/// Logs in, or sets the first password. `Err` carries what to tell the person.
pub async fn log_in(setup: bool, password: String, code: String) -> Result<(), String> {
    if password.is_empty() {
        return Err("Enter a password.".into());
    }
    if setup && password.chars().count() < 8 {
        return Err("Use at least 8 characters.".into());
    }
    let (path, body) = if setup {
        ("/api/setup", json!({ "password": password, "code": code }))
    } else {
        ("/api/login", json!({ "password": password }))
    };
    match api("POST", path, Some(body)).await {
        Ok((200, _)) => Ok(()),
        Ok((_, reply)) => Err(reply["error"]
            .as_str()
            .unwrap_or("That did not work. Try again.")
            .to_owned()),
        Err(()) => Err("Can't reach the router. Check that beacond is running, then try again.".into()),
    }
}

pub fn log_out(store: Store) {
    spawn_local(async move {
        if api("POST", "/api/logout", None).await.is_err() {
            store.say("Can't reach it, so you are still logged in.");
            return;
        }
        store.phase.set(Phase::Gate {
            setup: false,
            needs_code: false,
        });
        // Closing the socket is enough: its close handler re-checks the
        // session, finds none, and keeps the login screen up.
        crate::net::close();
    });
}

/// Changes the password. `Err` carries what to tell the person.
pub async fn change_password(current: String, new: String) -> Result<(), String> {
    if new.chars().count() < 8 {
        return Err("Use at least 8 characters for the new password.".into());
    }
    match api(
        "POST",
        "/api/password",
        Some(json!({ "current": current, "new": new })),
    )
    .await
    {
        Ok((200, _)) => Ok(()),
        Ok((_, body)) => Err(body["error"]
            .as_str()
            .unwrap_or("The password was not changed.")
            .to_owned()),
        Err(()) => Err("Can't reach the router.".into()),
    }
}
