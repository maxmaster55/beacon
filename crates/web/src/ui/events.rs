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
    if has(&["connection is down", "went down", "losing"]) {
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

/// An event as listed: the same thing happening again soon after is one row,
/// with how many times it has been.
#[derive(Clone, PartialEq)]
struct Row {
    /// When it first happened, which with its text tells rows apart.
    first: u64,
    last: u64,
    times: usize,
    text: String,
}

/// How many rows up a repeated event may be to count as "again".
const AGAIN: usize = 5;

/// The newest `most` rows of the events, newest first.
fn rows<'a>(newest_first: impl Iterator<Item = &'a LogEvent>, most: usize) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for event in newest_first {
        let full = rows.len() == most;
        let from = rows.len().saturating_sub(AGAIN);
        let again = rows[from..]
            .iter_mut()
            .find(|row| row.text == event.text && fmt::day(row.last) == fmt::day(event.time));
        match again {
            Some(row) => {
                row.first = event.time;
                row.times += 1;
            }
            None if full => break,
            None => rows.push(Row {
                first: event.time,
                last: event.time,
                times: 1,
                text: event.text.clone(),
            }),
        }
    }
    rows
}

/// The events, newest first; at most `limit` of them when given. The full
/// list is under one heading a day; a short one gives each its day instead.
#[component]
pub fn EventList(id: &'static str, #[prop(optional)] limit: Option<usize>, empty_id: &'static str) -> impl IntoView {
    let store = store();
    let shown = Memo::new(move |_| {
        store.events.with(|events| rows(events.iter().rev(), limit.unwrap_or(usize::MAX)))
    });
    // The newest row of each day carries that day's heading.
    let heading = move |row: &Row| {
        let day = fmt::day(row.last);
        let first = shown.with(|rows| rows.iter().find(|r| fmt::day(r.last) == day).is_some_and(|r| r == row));
        (limit.is_none() && first).then(|| fmt::long_day(row.last))
    };
    let none = move || store.events.with(|e| e.is_empty());
    view! {
        <div class="events" id=id hidden=none>
            <For each=move || shown.get() key=|row| (row.first, row.text.clone()) let:row>
                {
                    let mood = mood_for(&row.text);
                    let text = row.text.clone();
                    // The row as it is now: it may happen again.
                    let row = Memo::new(move |_| {
                        shown
                            .with(|rows| rows.iter().find(|r| r.first == row.first && r.text == row.text).cloned())
                            .unwrap_or_else(|| row.clone())
                    });
                    let day = Memo::new(move |_| row.with(heading));
                    let time = move || {
                        let last = row.with(|row| row.last);
                        if limit.is_some() { fmt::when(last) } else { fmt::clock(last) }
                    };
                    let times = move || {
                        let times = row.with(|row| row.times);
                        (times > 1).then(|| view! { <span class="event-times tag">{format!("{times} times")}</span> })
                    };
                    view! {
                        {move || day.get().map(|day| view! { <h2 class="event-day">{day}</h2> })}
                        <div class="event">
                            <span class="event-mark"><MascotStill mood=mood /></span>
                            <span class="event-text">{text}{times}</span>
                            <time class="event-time">{time}</time>
                        </div>
                    }
                }
            </For>
        </div>
        <p class="empty" id=empty_id hidden=move || !none()>
            "Nothing has happened yet. A device joining or a setting changing shows up here."
        </p>
    }
}
