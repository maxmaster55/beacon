//! Password and system: the login, how the page looks, and what this is.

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
