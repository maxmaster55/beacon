//! The toast: one line at the bottom of the page that springs in, waits a
//! few seconds and leaves.

use std::time::Duration;

use leptos::prelude::*;

use crate::motion::Spring;

const SHOWN: Duration = Duration::from_secs(4);

#[derive(Clone, Copy)]
pub struct Toast {
    text: RwSignal<String>,
    shown: RwSignal<bool>,
    timer: StoredValue<Option<TimeoutHandle>>,
}

impl Toast {
    pub fn new() -> Toast {
        Toast {
            text: RwSignal::new(String::new()),
            shown: RwSignal::new(false),
            timer: StoredValue::new(None),
        }
    }

    pub fn say(self, text: &str) {
        self.text.set(text.to_owned());
        self.shown.set(true);
        if let Some(timer) = self.timer.get_value() {
            timer.clear();
        }
        let timer = set_timeout_with_handle(move || self.hide(), SHOWN).ok();
        self.timer.set_value(timer);
    }

    pub fn hide(self) {
        if let Some(timer) = self.timer.get_value() {
            timer.clear();
        }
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
    view! {
        <div class="toast-anchor" aria-live="polite">
            <div
                class="toast"
                id="toast"
                class:on=move || toast.shown.get()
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
