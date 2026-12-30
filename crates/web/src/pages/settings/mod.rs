//! The settings page: a list of sections, and one section at a time, each a
//! set of panels bound to the draft.

mod alerts;
mod backup;
pub mod budget;
mod diagnostics;
mod disguise;
mod dns;
mod home;
mod internet;
mod name;
mod routes;
mod server;
mod sharing;
mod system;
mod vpn;
mod wifi;

use beacon_proto::net::{ClientMsg, FileKind, Role};
use leptos::prelude::*;

use crate::store::store;
use crate::ui::Icon;

/// Section id, label and icon, in the order they are listed.
pub const SECTIONS: [(&str, &str, &str); 15] = [
    ("home", "Home network", "network"),
    ("internet", "Internet", "globe"),
    ("wifi", "Wi-Fi", "wifi"),
    ("server", "Remote server", "waypoints"),
    ("disguise", "Filter bypass", "shield"),
    ("dns", "DNS and blocking", "funnel"),
    ("vpn", "VPN", "lock"),
    ("sharing", "Fair sharing", "gauge"),
    ("budget", "Data budget", "chart-pie"),
    ("name", "Name on the internet", "pencil"),
    ("routes", "Routes", "cable"),
    ("diagnostics", "Diagnostics", "activity"),
    ("alerts", "Alerts", "triangle-alert"),
    ("backup", "Backup and versions", "server"),
    ("system", "Password and system", "settings"),
];

const GROUPS: &[(&str, &[(&str, &str, &str)])] = &[
    (
        "Network",
        &[
            ("home", "Home network", "network"),
            ("internet", "Internet", "globe"),
            ("wifi", "Wi-Fi", "wifi"),
        ],
    ),
    (
        "Services",
        &[
            ("dns", "DNS and blocking", "funnel"),
            ("vpn", "VPN", "lock"),
            ("server", "Remote server", "waypoints"),
            ("disguise", "Filter bypass", "shield"),
            ("name", "Name on the internet", "pencil"),
        ],
    ),
    (
        "Traffic",
        &[
            ("sharing", "Fair sharing", "gauge"),
            ("budget", "Data budget", "chart-pie"),
            ("routes", "Routes", "cable"),
        ],
    ),
    (
        "System",
        &[
            ("diagnostics", "Diagnostics", "activity"),
            ("alerts", "Alerts", "triangle-alert"),
            ("backup", "Backup and versions", "server"),
            ("system", "Password and system", "settings"),
        ],
    ),
];

#[component]
pub fn Settings(#[prop(into)] section: Signal<String>) -> impl IntoView {
    let current = Memo::new(move |_| {
        let section = section.get();
        if SECTIONS.iter().any(|(id, ..)| *id == section) {
            section
        } else {
            "home".to_owned()
        }
    });
    // A phone has no room for the whole list, so there it folds behind the
    // section that is open.
    let open = RwSignal::new(false);
    let here = |id: &str| *SECTIONS.iter().find(|(s, ..)| *s == id).unwrap_or(&SECTIONS[0]);
    view! {
        <div class="page" data-page="settings">
            <h1 class="enter">"Settings"</h1>
            <div class="row top">
                <nav
                    class="subnav enter"
                    class:open=move || open.get()
                    style="--i:1"
                    id="subnav"
                    aria-label="Settings sections"
                >
                    <button
                        class="sub-now"
                        type="button"
                        aria-expanded=move || open.get().to_string()
                        aria-controls="sub-groups"
                        on:click=move |_| open.update(|open| *open = !*open)
                    >
                        <Icon name=Signal::derive(move || here(&current.get()).2) />
                        <span class="grow">{move || here(&current.get()).1}</span>
                        <span class="fold"><Icon name="chevron-down" /></span>
                    </button>
                    <div class="sub-groups" id="sub-groups">
                    {GROUPS
                        .iter()
                        .map(|&(group, items)| {
                            view! {
                                <div class="sub-group">
                                    <span class="sub-head">{group}</span>
                                    {items
                                        .iter()
                                        .map(|&(id, label, icon)| {
                                            view! {
                                                <a
                                                    class="sub-link"
                                                    href=format!("#settings/{id}")
                                                    on:click=move |_| open.set(false)
                                                    aria-current=move || (current.get() == id).then_some("page")
                                                >
                                                    <Icon name=icon />
                                                    {label}
                                                </a>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            }
                        })
                        .collect_view()}
                    </div>
                </nav>
                <div class="stack" id="settings-body">
                    {move || match current.get().as_str() {
                        "internet" => internet::Internet().into_any(),
                        "wifi" => wifi::Wifi().into_any(),
                        "disguise" => disguise::Disguise().into_any(),
                        "dns" => dns::Dns().into_any(),
                        "server" => server::Server().into_any(),
                        "vpn" => vpn::Vpn().into_any(),
                        "sharing" => sharing::Sharing().into_any(),
                        "budget" => budget::Budget().into_any(),
                        "name" => name::Name().into_any(),
                        "routes" => routes::Routes().into_any(),
                        "diagnostics" => diagnostics::Diagnostics().into_any(),
                        "alerts" => alerts::Alerts().into_any(),
                        "backup" => backup::Backup().into_any(),
                        "system" => system::System().into_any(),
                        _ => home::Home().into_any(),
                    }}
                </div>
            </div>
        </div>
    }
}

/// Ports that could carry the internet or the home network: (name, label).
pub fn wired_ports() -> Vec<(String, String)> {
    store().snap.with(|snap| {
        snap.links
            .iter()
            .filter(|link| !link.wireless && !matches!(link.role, Role::Vpn | Role::Guest))
            .filter(|link| {
                !link.name.starts_with("br-") && !link.name.starts_with("docker") && !link.name.starts_with("veth")
            })
            .map(|link| {
                let state = match (link.up, link.speed_mbit) {
                    (true, Some(speed)) if speed >= 1000 => format!("{} Gb/s, cable in", speed / 1000),
                    (true, Some(speed)) => format!("{speed} Mb/s, cable in"),
                    (true, None) => "cable in".to_owned(),
                    (false, _) => "no cable".to_owned(),
                };
                (link.name.clone(), format!("{} ({state})", link.name))
            })
            .collect()
    })
}

/// A button that shows one of the files Beacon writes.
#[component]
pub fn FileButton(label: &'static str, kind: FileKind, #[prop(optional)] draft: bool) -> impl IntoView {
    let file = crate::ui::word(&kind);
    view! {
        <button
            class="more"
            type="button"
            data-act="show-file"
            data-file=file
            on:click=move |_| store().request(ClientMsg::ShowFile { kind, draft })
        >
            {label}
        </button>
    }
}
