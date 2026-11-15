//! The login screen, and the first-run screen that sets the password.

use std::time::Duration;

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::motion::Spring;
use crate::session;
use crate::store::{store, Phase};

#[component]
pub fn Gate() -> impl IntoView {
    let store = store();
    let mode = Memo::new(move |_| match store.phase.get() {
        Phase::Gate { setup, needs_code } => Some((setup, needs_code)),
        _ => None,
    });
    let setup = move || mode.get().is_some_and(|(setup, _)| setup);
    let needs_code = move || mode.get().is_some_and(|(setup, code)| setup && code);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let password = NodeRef::<html::Input>::new();
    let code = NodeRef::<html::Input>::new();

    // A refusal shakes the card.
    let nudge = Spring::new(0.0, "expressive");
    let shake = move || {
        nudge.to(1.0);
        nudge.to_after(0.0, 0.07);
    };

    // Focus the first field each time the gate appears.
    Effect::new(move |was: Option<bool>| {
        let shown = mode.get().is_some();
        if shown && was != Some(true) {
            error.set(None);
            request_animation_frame(move || {
                let first = if needs_code() { code.get_untracked() } else { password.get_untracked() };
                if let Some(first) = first {
                    let _ = first.focus();
                }
            });
        }
        shown
    });

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let typed = password.get_untracked().map(|i| i.value()).unwrap_or_default();
        let typed_code = code.get_untracked().map(|i| i.value()).unwrap_or_default();
        let setup = setup();
        busy.set(true);
        spawn_local(async move {
            let result = session::log_in(setup, typed, typed_code).await;
            busy.set(false);
            match result {
                Ok(()) => {
                    for input in [password.get_untracked(), code.get_untracked()].into_iter().flatten() {
                        input.set_value("");
                    }
                    error.set(None);
                    store.phase.set(Phase::App);
                    store.retries.set_value(0);
                    store.connect();
                }
                Err(message) => {
                    error.set(Some(message));
                    shake();
                    set_timeout(
                        move || {
                            if let Some(input) = password.get_untracked() {
                                let _ = input.focus();
                            }
                        },
                        Duration::from_millis(10),
                    );
                }
            }
        });
    };

    view! {
        <section class="gate" id="gate" hidden=move || mode.get().is_none()>
            <form
                class="gate-card enter"
                id="gate-form"
                novalidate
                data-mode=move || if setup() { "setup" } else { "login" }
                style:translate=move || format!("{:.2}px 0", nudge.get() * 12.0)
                on:submit=submit
            >
                <span class="logo" aria-hidden="true"><span></span><span></span></span>
                <h1 id="gate-title">{move || if setup() { "Set a password." } else { "Welcome back." }}</h1>
                <p id="gate-text">
                    {move || match (setup(), needs_code()) {
                        (true, true) => "This router has no password yet. Choose one, and enter the setup code beacond printed when it started.",
                        (true, false) => "This router has no password yet. Choose one to protect it; you will need it on every device.",
                        _ => "Enter your password to manage this router.",
                    }}
                </p>
                <label class="field" id="gate-code-field" hidden=move || !needs_code()>
                    <span class="field-label">"Setup code"</span>
                    <input node_ref=code id="gate-code" inputmode="numeric" autocomplete="one-time-code" maxlength="6" />
                </label>
                <label class="field">
                    <span class="field-label">"Password"</span>
                    <input
                        node_ref=password
                        id="gate-password"
                        type="password"
                        autocomplete=move || if setup() { "new-password" } else { "current-password" }
                    />
                </label>
                <p class="gate-error" id="gate-error" role="alert" hidden=move || error.with(Option::is_none)>
                    {move || error.get().unwrap_or_default()}
                </p>
                <button class="primary" id="gate-submit" type="submit" disabled=move || busy.get()>
                    {move || if setup() { "Set password" } else { "Log in" }}
                </button>
            </form>
        </section>
    }
}
