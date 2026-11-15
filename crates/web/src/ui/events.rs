//! What happened on the network, newest first, each with the mascot's face
//! for it.

use beacon_proto::Event as LogEvent;
use leptos::prelude::*;

use crate::fmt;
use crate::mascot::{MascotStill, Mood};
use crate::store::store;

/// Which face fits an event.
fn mood_for(text: &str) -> Mood {
    let lower = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    if has(&["went down", "losing"]) {
        Mood::Sad
    } else if has(&["could not", "stopped", "not installed", "failed"]) {
        Mood::Cross
    } else if has(&["joined"]) {
        Mood::Notify
    } else if has(&["kept"]) {
        Mood::Check
    } else if has(&["back.", "resolved", "updated", "now points"]) {
        Mood::Happy
    } else if has(&["vpn"]) {
        Mood::Listening
    } else if has(&["nobody pressed", "earlier settings"]) {
        Mood::Confused
    } else {
        Mood::Idle
    }
}

/// The events, newest first; at most `limit` of them when given.
#[component]
pub fn EventList(id: &'static str, #[prop(optional)] limit: Option<usize>, empty_id: &'static str) -> impl IntoView {
    let store = store();
    // Keyed by time and text: an event never changes once it has happened.
    let shown = move || {
        store.events.with(|events| {
            events
                .iter()
                .rev()
                .take(limit.unwrap_or(usize::MAX))
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let none = move || store.events.with(|e| e.is_empty());
    view! {
        <div class="events" id=id hidden=none>
            <For each=shown key=|e: &LogEvent| (e.time, e.text.clone()) let:event>
                <div class="event">
                    <span class="event-mark"><MascotStill mood=mood_for(&event.text) /></span>
                    <span class="event-text">{event.text.clone()}</span>
                    <time class="event-time">{fmt::clock(event.time)}</time>
                </div>
            </For>
        </div>
        <p class="empty" id=empty_id hidden=move || !none()>
            "Nothing has happened yet. A device joining or a setting changing shows up here."
        </p>
    }
}
