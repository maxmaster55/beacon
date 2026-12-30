//! The "go to" palette: Ctrl or Cmd with K, then type a name.

use leptos::html;
use leptos::prelude::*;

use crate::pages::settings::SECTIONS;
use crate::route::go;
use crate::store::{store, Phase};

const SHOWN: usize = 8;

/// A place to go: its label, what kind of thing it is, and its hash.
type Item = (String, &'static str, String);

fn everything() -> Vec<Item> {
    let mut all: Vec<Item> = [
        ("Overview", "overview"),
        ("Devices", "devices"),
        ("Firewall", "firewall"),
        ("Activity", "activity"),
    ]
    .into_iter()
    .map(|(label, hash)| (label.to_owned(), "Page", hash.to_owned()))
    .collect();
    for (id, label, _) in SECTIONS {
        all.push((label.to_owned(), "Settings", format!("settings/{id}")));
    }
    store().snap.with_untracked(|snap| {
        for device in &snap.devices {
            all.push((device.name.clone(), "Device", format!("device/{}", device.mac)));
        }
    });
    all
}

#[component]
pub fn Palette() -> impl IntoView {
    let store = store();
    let dialog = NodeRef::<html::Dialog>::new();
    let input = NodeRef::<html::Input>::new();
    let query = RwSignal::new(String::new());
    let selected = RwSignal::new(0usize);
    let items = Memo::new(move |_| {
        let query = query.get().trim().to_lowercase();
        // Names that start with the query come before ones that only contain it.
        let mut found: Vec<Item> = everything()
            .into_iter()
            .filter(|(label, ..)| label.to_lowercase().contains(&query))
            .collect();
        found.sort_by_key(|(label, ..)| !label.to_lowercase().starts_with(&query));
        found.truncate(SHOWN);
        found
    });
    // The chosen row stays in sight, also after the list changed under it.
    Effect::new(move |_| {
        items.track();
        let index = selected.get();
        request_animation_frame(move || {
            let list = document().get_element_by_id("palette-list");
            let row = list.as_ref().and_then(|list| list.children().item(index as u32));
            if let (Some(list), Some(row)) = (list, row) {
                let (frame, row) = (list.get_bounding_client_rect(), row.get_bounding_client_rect());
                let by = (row.bottom() - frame.bottom()).max(0.0) + (row.top() - frame.top()).min(0.0);
                list.set_scroll_top(list.scroll_top() + by.round() as i32);
            }
        });
    });
    let close = move || {
        if let Some(dialog) = dialog.get_untracked() {
            dialog.close();
        }
    };
    let pick = move |index: usize| {
        if let Some((_, _, hash)) = items.with_untracked(|items| items.get(index).cloned()) {
            go(&hash);
        }
        close();
    };

    let handle = window_event_listener(leptos::ev::keydown, move |e| {
        if !((e.ctrl_key() || e.meta_key()) && e.key().eq_ignore_ascii_case("k")) {
            return;
        }
        e.prevent_default();
        // Not over the login screen, and not over another dialog.
        let busy = document().query_selector("dialog[open]").ok().flatten().is_some();
        if store.phase.get_untracked() != Phase::App || busy {
            return;
        }
        let (Some(dialog), Some(input)) = (dialog.get_untracked(), input.get_untracked()) else {
            return;
        };
        input.set_value("");
        query.set(String::new());
        selected.set(0);
        let _ = dialog.show_modal();
    });
    on_cleanup(move || handle.remove());

    let keys = move |e: leptos::ev::KeyboardEvent| {
        let step: isize = match e.key().as_str() {
            "ArrowDown" => 1,
            "ArrowUp" => -1,
            "Enter" => {
                e.prevent_default();
                return pick(selected.get_untracked());
            }
            _ => return,
        };
        e.prevent_default();
        let count = items.with_untracked(Vec::len) as isize;
        if count > 0 {
            selected.update(|s| *s = (*s as isize + step).rem_euclid(count) as usize);
        }
    };

    view! {
        <dialog class="palette" id="palette" aria-label="Go to" node_ref=dialog>
            <input
                node_ref=input
                id="palette-input"
                type="text"
                placeholder="Go to a device or page"
                autocomplete="off"
                spellcheck="false"
                role="combobox"
                aria-expanded="true"
                aria-controls="palette-list"
                on:input=move |ev| {
                    query.set(event_target_value(&ev));
                    selected.set(0);
                }
                on:keydown=keys
            />
            <div id="palette-list" role="listbox">
                {move || {
                    let list = items.get();
                    if list.is_empty() {
                        return view! { <p class="empty">"Nothing by that name."</p> }.into_any();
                    }
                    list.into_iter()
                        .enumerate()
                        .map(|(index, (label, kind, _))| {
                            view! {
                                <button
                                    class="pal"
                                    role="option"
                                    type="button"
                                    aria-selected=move || (selected.get() == index).to_string()
                                    on:click=move |_| pick(index)
                                    on:pointermove=move |_| selected.set(index)
                                >
                                    <span>{label}</span>
                                    <small>{kind}</small>
                                </button>
                            }
                        })
                        .collect_view()
                        .into_any()
                }}
            </div>
        </dialog>
    }
}
