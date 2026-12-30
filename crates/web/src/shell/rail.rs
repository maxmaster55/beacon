//! The navigation rail. On a phone it becomes a bar along the bottom.

use leptos::prelude::*;

use crate::session;
use crate::store::store;
use crate::theme::{self, THEMES};
use crate::ui::Icon;

/// Rail item id, label, icon and where it goes.
const ITEMS: [(&str, &str, &str, &str); 5] = [
    ("overview", "Overview", "house", "#overview"),
    ("devices", "Devices", "monitor-smartphone", "#devices"),
    ("firewall", "Firewall", "shield", "#firewall"),
    ("activity", "Activity", "activity", "#activity"),
    ("settings", "Settings", "settings", "#settings/home"),
];

#[component]
pub fn Rail() -> impl IntoView {
    let store = store();
    let section = Memo::new(move |_| store.route.with(|r| r.section().to_owned()));
    view! {
        <nav class="rail" aria-label="Sections">
            <a class="logo" href="#overview" aria-label="Beacon"><span></span><span></span></a>
            <div class="rail-items">
                {ITEMS
                    .iter()
                    .map(|&(id, label, icon, href)| {
                        let on = move || section.with(|s| s == id);
                        view! {
                            <a
                                class="nav"
                                class:on=on
                                href=href
                                data-nav=id
                                aria-current=move || on().then_some("page")
                            >
                                <span class="nav-pill"><span class="nav-ind"></span><Icon name=icon /></span>
                                <span class="nav-label">{label}</span>
                            </a>
                        }
                    })
                    .collect_view()}
            </div>
            <div class="rail-foot">
                <button class="nav" id="theme-btn" type="button" popovertarget="themes">
                    <span class="nav-pill"><span class="nav-ind"></span><Icon name="palette" /></span>
                    <span class="nav-label">"Theme"</span>
                </button>
                <button class="nav" id="logout" type="button" on:click=move |_| session::log_out(store)>
                    <span class="nav-pill"><span class="nav-ind"></span><Icon name="log-out" /></span>
                    <span class="nav-label">"Log out"</span>
                </button>
            </div>
            <div class="theme-menu" id="themes" popover="auto">
                <ThemePicker />
            </div>
        </nav>
    }
}

/// The colour themes, each a swatch and its name.
#[component]
pub fn ThemePicker(#[prop(optional)] large: bool) -> impl IntoView {
    let current = store().theme;
    view! {
        <div class=if large { "themes large" } else { "themes" } role="group" aria-label="Colour theme">
            {THEMES
                .iter()
                .map(|&(id, label, colour, radius)| {
                    view! {
                        <button
                            class="theme"
                            type="button"
                            data-theme=id
                            title=label
                            aria-label=format!("{label} theme")
                            aria-pressed=move || (current.get() == id).to_string()
                            on:click=move |_| theme::choose(current, id)
                        >
                            <span style=format!("background:{colour};border-radius:{radius}")></span>
                            <b>{label}</b>
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}
