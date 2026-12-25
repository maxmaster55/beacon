//! Password and system: the login, how the page looks, updates, and what
//! this is.

use beacon_proto::net::ClientMsg;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::session;
use crate::shell::ThemePicker;
use crate::store::store;
use crate::ui::{Icon, Panel};

#[component]
pub fn System() -> impl IntoView {
    let store = store();
    let current = NodeRef::<html::Input>::new();
    let new = NodeRef::<html::Input>::new();
    let note = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let change = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let value = |input: NodeRef<html::Input>| input.get_untracked().map(|i| i.value()).unwrap_or_default();
        let (old, fresh) = (value(current), value(new));
        busy.set(true);
        spawn_local(async move {
            let result = session::change_password(old, fresh).await;
            busy.set(false);
            match result {
                Ok(()) => {
                    for input in [current.get_untracked(), new.get_untracked()].into_iter().flatten() {
                        input.set_value("");
                    }
                    note.set(None);
                    store.say("Password changed. Other devices were logged out.");
                }
                Err(message) => note.set(Some(message)),
            }
        });
    };
    view! {
        <Panel title="Password">
            <form class="form" on:submit=change>
                <label class="field">
                    <span class="field-label">"Current password"</span>
                    <input node_ref=current id="password-current" type="password" autocomplete="current-password" />
                </label>
                <label class="field">
                    <span class="field-label">"New password"</span>
                    <input node_ref=new id="password-new" type="password" autocomplete="new-password" minlength="8" />
                </label>
                <p class="form-note" id="password-note" role="status" hidden=move || note.with(Option::is_none)>
                    {move || note.get().unwrap_or_default()}
                </p>
                <div class="actions">
                    <button class="primary small" type="submit" data-act="password" disabled=move || busy.get()>"Change password"</button>
                </div>
            </form>
        </Panel>
        <Panel title="Appearance">
            <p>"Four themes, Night being the dark one. The choice is kept on this device."</p>
            <ThemePicker large=true />
        </Panel>
        <Updates />
        <Panel title="About">
            <p>
                {move || {
                    if store.demo.get() {
                        "This is a simulated network. Settings are checked and saved, but nothing real is changed."
                    } else {
                        "Beacon changes this machine through systemd-networkd, nftables, dnsmasq and hostapd. Removing Beacon and restarting gives the machine back as it was."
                    }
                }}
            </p>
            <div class="actions">
                <button class="more" type="button" on:click=move |_| session::log_out(store)>
                    <Icon name="log-out" />
                    "Log out"
                </button>
            </div>
        </Panel>
    }
}

/// Beacon's own version, and installing a newer one.
#[component]
fn Updates() -> impl IntoView {
    let store = store();
    let release = store.release;
    Effect::new(move |_| {
        if store.online.get() {
            let _ = store.send(&ClientMsg::Release);
        }
    });
    let says = move || {
        release.with(|r| {
            if !r.text.is_empty() {
                r.text.clone()
            } else if r.can_install {
                "Beacon looks for a new version once a day, and installs it when you say so.".to_owned()
            } else {
                String::new()
            }
        })
    };
    let install = move |_| {
        let version = release.with_untracked(|r| r.latest.clone()).unwrap_or_default();
        store.sheet.ask(
            format!("Update to Beacon {version}?"),
            "Update",
            false,
            || {
                view! {
                    <p>
                        "Beacon restarts into the new version, and this page loads again. Devices at home can lose the internet for a few seconds, and with PPPoE or Beacon's own Wi-Fi for up to a minute."
                    </p>
                }
            },
            move || store.request(ClientMsg::InstallRelease),
        );
    };
    view! {
        <Panel title="Updates">
            <p>
                "This is Beacon " <span id="beacon-version">{move || release.with(|r| r.current.clone())}</span> ". "
                <span id="release-text" role="status">{says}</span>
            </p>
            <div class="actions">
                <Show when=move || release.with(|r| r.ready && r.can_install)>
                    <button class="primary small" type="button" data-act="install-release" on:click=install>"Update"</button>
                </Show>
                <button class="more" type="button" data-act="check-release" on:click=move |_| store.request(ClientMsg::CheckRelease)>
                    "Look for a new version"
                </button>
            </div>
        </Panel>
    }
}
