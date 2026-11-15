//! The navigation rail. On a phone it becomes a bar along the bottom.

use leptos::prelude::*;

use crate::session;
use crate::store::store;
use crate::theme::{self, THEMES};
use crate::ui::Icon;

/// Rail item id, label, icon and where it goes.
const ITEMS: [(&str, &str, &str, &str); 8] = [
    ("overview", "Overview", "house", "#overview"),
    ("devices", "Devices", "monitor-smartphone", "#devices"),
    ("internet", "Internet", "globe", "#settings/internet"),
    ("wifi", "Wi-Fi", "wifi", "#settings/wifi"),
    ("firewall", "Firewall", "shield", "#firewall"),
    ("dns", "DNS", "funnel", "#settings/dns"),
    ("vpn", "VPN", "lock", "#settings/vpn"),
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
                        // The bar on a phone has room for the main pages
                        // only: Settings stands in for its own sections.
                        let shortcut = matches!(id, "internet" | "wifi" | "dns" | "vpn");
                        let in_settings = move || id == "settings" && store.route.with(|r| r.page == "settings");
                        view! {
                            <a
                                class="nav"
                                class:on=on
                                class:shortcut=shortcut
                                class:in-settings=in_settings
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
                <ThemePicker />
                <button class="nav" id="logout" type="button" on:click=move |_| session::log_out(store)>
                    <span class="nav-pill"><span class="nav-ind"></span><Icon name="log-out" /></span>
                    <span class="nav-label">"Log out"</span>
                </button>
            </div>
        </nav>
    }
}

/// The four colour themes, as swatches in the shape of their name.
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
                            {large.then(|| view! { <b>{label}</b> })}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}
