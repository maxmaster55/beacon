//! The toast: one line at the bottom of the page that springs in, waits a
//! few seconds and leaves.

use std::time::Duration;

use leptos::prelude::*;

use crate::motion::Spring;

/// Long enough to read it: from 4 seconds up to 15.
fn shown_for(text: &str) -> Duration {
    Duration::from_millis((1500 + 60 * text.chars().count() as u64).clamp(4000, 15_000))
}

#[derive(Clone, Copy)]
pub struct Toast {
    text: RwSignal<String>,
    shown: RwSignal<bool>,
    timer: StoredValue<Option<TimeoutHandle>>,
    /// Pointed at, and focused: it stays for as long as it is either.
    pointed: StoredValue<bool>,
    focused: StoredValue<bool>,
    /// While a sheet is open a toast would be behind it: what it had to say,
    /// for when the sheet closes.
    held: StoredValue<Option<String>>,
    holding: StoredValue<bool>,
}

impl Toast {
    pub fn new() -> Toast {
        Toast {
            text: RwSignal::new(String::new()),
            shown: RwSignal::new(false),
            timer: StoredValue::new(None),
            pointed: StoredValue::new(false),
            focused: StoredValue::new(false),
            held: StoredValue::new(None),
            holding: StoredValue::new(false),
        }
    }

    pub fn say(self, text: &str) {
        if self.holding.get_value() {
            self.held.set_value(Some(text.to_owned()));
            return;
        }
        self.text.set(text.to_owned());
        self.shown.set(true);
        self.start();
    }

    /// Keeps what is said from now on until [`Toast::release`].
    pub fn hold(self) {
        self.holding.set_value(true);
    }

    pub fn release(self) {
        self.holding.set_value(false);
        if let Some(text) = self.held.try_update_value(Option::take).flatten() {
            self.say(&text);
        }
    }

    /// Starts counting the time it stays, from the beginning, unless someone
    /// is at it.
    fn start(self) {
        self.stop();
        if self.pointed.get_value() || self.focused.get_value() {
            return;
        }
        let time = self.text.with_untracked(|text| shown_for(text));
        self.timer.set_value(set_timeout_with_handle(move || self.hide(), time).ok());
    }

    fn stop(self) {
        if let Some(timer) = self.timer.get_value() {
            timer.clear();
        }
        self.timer.set_value(None);
    }

    pub fn hide(self) {
        self.stop();
        // Whoever was at it no longer is, and gets no event for that.
        self.pointed.set_value(false);
        self.focused.set_value(false);
        self.shown.set(false);
    }
}

impl Default for Toast {
    fn default() -> Self {
        Toast::new()
    }
}

#[component]
pub fn ToastHost(toast: Toast) -> impl IntoView {
    let spring = Spring::follow(0.0, "default", move || if toast.shown.get() { 1.0 } else { 0.0 });
    let v = spring.signal();
    let at = move |flag: StoredValue<bool>, now: bool| {
        flag.set_value(now);
        if toast.shown.get_untracked() {
            toast.start();
        }
    };
    view! {
        <div class="toast-anchor" aria-live="polite">
            <div
                class="toast"
                id="toast"
                class:on=move || toast.shown.get()
                on:pointerenter=move |_| at(toast.pointed, true)
                on:pointerleave=move |_| at(toast.pointed, false)
                on:focusin=move |_| at(toast.focused, true)
                on:focusout=move |_| at(toast.focused, false)
                // It takes up no room once it has faded.
                hidden=move || !toast.shown.get() && v.get() < 0.02
                style:opacity=move || format!("{:.3}", v.get().clamp(0.0, 1.0))
                style:transform=move || {
                    let v = v.get();
                    format!("translateY({:.2}px) scale({:.3})", (1.0 - v) * 12.0, 0.96 + 0.04 * v)
                }
            >
                <span id="toast-text">{move || toast.text.get()}</span>
                <button id="toast-btn" type="button" on:click=move |_| toast.hide()>"Dismiss"</button>
            </div>
        </div>
    }
}
