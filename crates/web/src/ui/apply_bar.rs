//! Safe apply: the bar that holds changes not applied yet, then counts down
//! the minute in which to keep them.

use std::time::Duration;

use beacon_proto::net::ClientMsg;
use leptos::prelude::*;

use crate::mascot::{self, Mood};
use crate::motion::Spring;
use crate::store::store;

#[component]
pub fn ApplyBar() -> impl IntoView {
    let store = store();
    let changes = Memo::new(move |_| store.staged.with(|s| s.changes.len()));
    let left = store.confirm_left;
    let now = Memo::new(move |_| match (left.get(), changes.get()) {
        (Some(seconds), _) => Some(Showing::Confirm(seconds)),
        (None, 0) => None,
        (None, n) => Some(Showing::Waiting(n)),
    });
    let wanted = Memo::new(move |_| now.with(Option::is_some));
    // What it last showed, kept while it fades away.
    let last = RwSignal::new(None::<Showing>);
    Effect::new(move |_| {
        if let Some(showing) = now.get() {
            last.set(Some(showing));
        }
    });
    let spring = Spring::follow(0.0, "expressive", move || if wanted.get() { 1.0 } else { 0.0 });
    let v = spring.signal();
    // It leaves the page's tab order once it has faded.
    let hidden = RwSignal::new(true);
    Effect::new(move |_| {
        if wanted.get() {
            hidden.set(false);
        } else {
            set_timeout(
                move || {
                    if !wanted.get_untracked() {
                        hidden.set(true);
                    }
                },
                Duration::from_millis(260),
            );
        }
    });

    let review = move |_| {
        let items = store.staged.with_untracked(|s| s.changes.clone());
        store.sheet.ask(
            "Changes not applied yet",
            "Apply",
            false,
            move || {
                view! {
                    <p>"These are waiting. Apply puts them on the router; you then have a minute to keep them."</p>
                    <ul class="changes">
                        {items.iter().map(|change| view! { <li>{change.clone()}</li> }).collect_view()}
                    </ul>
                }
            },
            move || store.request(ClientMsg::Apply),
        );
    };
    let keep = move |_| {
        store.request(ClientMsg::Keep);
        mascot::flash(Mood::Proud, 2.4, Mood::Idle);
    };

    // What a screen reader says: not every second of the minute.
    let aloud = Memo::new(move |_| match now.get() {
        None => String::new(),
        Some(Showing::Waiting(1)) => "1 change is not applied yet.".to_owned(),
        Some(Showing::Waiting(n)) => format!("{n} changes are not applied yet."),
        Some(Showing::Confirm(31..)) => "Applied. Press Keep within a minute, or the earlier settings come back.".to_owned(),
        Some(Showing::Confirm(11..)) => "30 seconds left to press Keep.".to_owned(),
        Some(Showing::Confirm(_)) => "10 seconds left to press Keep.".to_owned(),
    });

    view! {
        <p class="sr" role="alert">{move || aloud.get()}</p>
        <div class="apply-anchor">
            <div
                class="apply"
                id="apply"
                hidden=move || hidden.get()
                style:opacity=move || format!("{:.3}", v.get().clamp(0.0, 1.0))
                style:transform=move || {
                    let v = v.get();
                    format!("translateY({:.2}px) scale({:.3})", (1.0 - v) * 28.0, 0.94 + 0.06 * v)
                }
            >
                {move || match last.get() {
                    Some(Showing::Confirm(seconds)) => {
                        view! {
                            // The ring empties as the minute runs out.
                            <span
                                class="ring"
                                aria-hidden="true"
                                style=format!("--left:{}%", (seconds * 100 / 60).min(100))
                            ></span>
                            <span>
                                "Applied. Keep these settings? Going back in "
                                <span class="count">{format!("{seconds} s")}</span>
                            </span>
                            <span class="actions">
                                <button class="more" type="button" data-act="revert" on:click=move |_| store.request(ClientMsg::Revert)>
                                    "Go back now"
                                </button>
                                <button class="primary small" type="button" data-act="keep" on:click=keep>
                                    "Keep"
                                </button>
                            </span>
                        }
                            .into_any()
                    }
                    Some(Showing::Waiting(n)) => {
                        view! {
                            <span>
                                <span class="count">{n}</span>
                                {if n == 1 { " change is not applied yet" } else { " changes are not applied yet" }}
                            </span>
                            <span class="actions">
                                <button class="more" type="button" data-act="discard" on:click=move |_| store.request(ClientMsg::Discard)>
                                    "Discard"
                                </button>
                                <button class="more" type="button" data-act="review" on:click=review>
                                    "Review"
                                </button>
                                <button class="primary small" type="button" data-act="apply" on:click=move |_| store.request(ClientMsg::Apply)>
                                    "Apply"
                                </button>
                            </span>
                        }
                            .into_any()
                    }
                    None => ().into_any(),
                }}
            </div>
        </div>
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Showing {
    /// Applied, with this many seconds left to keep it.
    Confirm(u32),
    /// This many changes wait to be applied.
    Waiting(usize),
}
