//! The device list: who is on the network, what each is using, and a
//! switch for its internet.

use beacon_proto::net::{Config, Device, Held, Medium};
use leptos::prelude::*;

use crate::fmt;
use crate::motion;
use crate::store::store;
use crate::ui::{Blob, Filters, Switch, Tag};

/// How the list can be ordered; the figure on each row follows the order.
const SORTS: [(&str, &str); 4] = [
    ("name", "By name"),
    ("now", "Using now"),
    ("today", "Today"),
    ("period", "This period"),
];

const FILTERS: [(&str, &str); 6] = [
    ("all", "All"),
    ("online", "Online"),
    ("wifi", "Wi-Fi"),
    ("cable", "Cable"),
    ("blocked", "Blocked"),
    ("new", "New"),
];

/// The icon for what a device is guessed to be.
pub fn icon_for(kind: &str) -> &'static str {
    match kind {
        "phone" => "smartphone",
        "laptop" => "laptop",
        "tv" => "tv",
        "printer" => "printer",
        "camera" => "cctv",
        "speaker" => "speaker",
        "console" => "gamepad-2",
        "server" => "server",
        "chip" => "cpu",
        _ => "monitor-smartphone",
    }
}

pub fn medium_word(device: &Device) -> &'static str {
    if !device.online {
        return "Away";
    }
    match device.medium {
        Medium::Cable => "Cable",
        Medium::Wifi2 => "Wi-Fi 2.4 GHz",
        Medium::Wifi5 => "Wi-Fi 5 GHz",
        Medium::Vpn => "VPN",
        Medium::Unknown => "Connected",
    }
}

/// Which of the four shapes a device has: the same wherever it is listed.
pub fn shape_of(mac: &str) -> usize {
    let sum = mac.bytes().fold(7usize, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
    (sum >> 3) % 4
}

/// A Wi-Fi signal as bars out of three, and in a word.
pub fn signal(dbm: i32) -> (u8, &'static str) {
    match dbm {
        -60.. => (3, "strong"),
        -72..=-61 => (2, "fair"),
        _ => (1, "weak"),
    }
}

pub fn wireless(device: &Device) -> bool {
    matches!(device.medium, Medium::Wifi2 | Medium::Wifi5)
}

/// "3 hours ago", for when a device was last seen.
pub fn ago(then: u64) -> String {
    let now = (js_sys::Date::now() / 1000.0) as u64;
    match now.saturating_sub(then) {
        // Known from an earlier run, not seen in this one.
        _ if then == 0 => "before Beacon last started".to_owned(),
        s if s < 90 => "a moment ago".to_owned(),
        s => format!("{} ago", fmt::duration(s)),
    }
}

pub fn blocked(draft: &Config, mac: &str) -> bool {
    draft.rule_for(mac).is_some_and(|rule| rule.blocked)
}

fn matches(draft: &Config, device: &Device, filter: &str) -> bool {
    match filter {
        "online" => device.online,
        "wifi" => device.online && wireless(device),
        "cable" => device.online && device.medium == Medium::Cable,
        "blocked" => blocked(draft, &device.mac),
        "new" => device.is_new,
        _ => true,
    }
}

/// Flips a device's internet access in the draft.
pub fn toggle_block(mac: &str) {
    let store = store();
    let now = store.draft.with_untracked(|d| blocked(d, mac));
    store.edit(|draft| draft.rule_mut(mac).blocked = !now);
}

#[component]
pub fn Devices() -> impl IntoView {
    let store = store();
    let filter = RwSignal::new("all".to_owned());
    let sort = RwSignal::new("name".to_owned());
    let query = RwSignal::new(String::new());
    let chips = Signal::derive(move || {
        store.snap.with(|snap| {
            store.draft.with(|draft| {
                FILTERS
                    .iter()
                    .map(|(id, label)| {
                        let count = snap.devices.iter().filter(|d| matches(draft, d, id)).count();
                        ((*id).to_owned(), format!("{label} {count}"))
                    })
                    .collect::<Vec<_>>()
            })
        })
    });
    let shown = Memo::new(move |_| {
        let query = query.get();
        let filter = filter.get();
        store.snap.with(|snap| {
            store.draft.with(|draft| {
                let mut list: Vec<&Device> = snap
                    .devices
                    .iter()
                    .filter(|d| matches(draft, d, &filter))
                    .filter(|d| {
                        query.is_empty()
                            || [&d.name, &d.ip, &d.vendor, &d.hostname, &d.mac]
                                .iter()
                                .any(|text| text.to_lowercase().contains(query.as_str()))
                    })
                    .collect();
                // The server lists online devices first, then by name.
                match sort.get().as_str() {
                    "now" => list.sort_by(|a, b| b.down.total_cmp(&a.down)),
                    "today" => list.sort_by_key(|d| std::cmp::Reverse(d.today.total())),
                    "period" => list.sort_by_key(|d| std::cmp::Reverse(d.period.total())),
                    _ => {}
                }
                list.into_iter().map(|d| d.mac.clone()).collect::<Vec<_>>()
            })
        })
    });
    let sorts: Vec<(String, String)> = SORTS.iter().map(|(id, label)| ((*id).to_owned(), (*label).to_owned())).collect();
    let none_known = move || store.snap.with(|s| s.devices.is_empty());
    let count = move || {
        store.snap.with(|s| {
            let online = s.devices.iter().filter(|d| d.online).count();
            match s.devices.len() - online {
                0 => format!("{online} online"),
                away => format!("{online} online · {away} away"),
            }
        })
    };
    // By name, those at home come first; each part has a heading when there
    // are both. The other orders mix them.
    let heading = move |mac: &str| {
        if sort.with(|s| s != "name") {
            return None;
        }
        store.snap.with(|snap| {
            shown.with(|list| {
                let online = |mac: &str| snap.devices.iter().any(|d| d.mac == mac && d.online);
                let first_away = list.iter().position(|m| !online(m)).filter(|at| *at > 0)?;
                match list.iter().position(|m| m == mac)? {
                    0 => Some("At home"),
                    at if at == first_away => Some("Away"),
                    _ => None,
                }
            })
        })
    };
    motion::FlipGroup::watch("dev-list", "data-device");
    view! {
        <div class="page" data-page="devices">
            <div class="apps-head enter">
                <div class="head-title">
                    <h1>"Devices"</h1>
                    <p id="dev-count" hidden=none_known>{count}</p>
                </div>
                <label class="search-box">
                    <span class="sr">"Search devices"</span>
                    <input
                        class="search"
                        id="dev-search"
                        type="search"
                        placeholder="Name, address or maker"
                        on:input=move |ev| query.set(event_target_value(&ev).trim().to_lowercase())
                    />
                </label>
            </div>
            <div class="chipsets enter" style="--i:1">
                <Filters
                    label="Filter devices"
                    id="dev-filters"
                    options=chips
                    current=filter
                    pick=Callback::new(move |id: String| filter.set(id))
                />
                <Filters
                    label="Order devices"
                    id="dev-sort"
                    options=sorts
                    current=sort
                    pick=Callback::new(move |id: String| sort.set(id))
                />
            </div>
            <section class="panel tight enter" style="--i:2" aria-label="Device list">
                <div class="list" id="dev-list">
                    <For each=move || shown.get() key=|mac| mac.clone() let:mac>
                        {
                            let heading = Memo::new({
                                let mac = mac.clone();
                                move |_| heading(&mac)
                            });
                            view! {
                                {move || heading.get().map(|text| view! { <h2 class="list-head">{text}</h2> })}
                                <DeviceRow mac=mac sort=sort />
                            }
                        }
                    </For>
                </div>
                <p class="empty" id="dev-empty" hidden=move || !shown.with(Vec::is_empty)>
                    {move || {
                        if none_known() {
                            "No devices have been seen yet. They appear here as they join the network."
                        } else {
                            "No device matches. Try another filter or search."
                        }
                    }}
                </p>
            </section>
        </div>
    }
}

#[component]
fn DeviceRow(mac: String, #[prop(into)] sort: Signal<String>) -> impl IntoView {
    let store = store();
    let device = Memo::new({
        let mac = mac.clone();
        move |_| store.snap.with(|s| s.devices.iter().find(|d| d.mac == mac).cloned().unwrap_or_default())
    });
    let is_blocked = Memo::new({
        let mac = mac.clone();
        move |_| store.draft.with(|d| blocked(d, &mac))
    });
    let online = move || device.with(|d| d.online);
    let sub = move || {
        device.with(|d| {
            if d.online {
                [d.ip.as_str(), d.vendor.as_str()]
                    .iter()
                    .filter(|part| !part.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" · ")
            } else {
                format!("Last seen {}", ago(d.last_seen))
            }
        })
    };
    let toggle_mac = mac.clone();
    view! {
        <div class="item wide" data-device=mac.clone()>
            <Blob
                index=shape_of(&mac)
                lively=Signal::derive(move || online() && !is_blocked.get())
                icon=Signal::derive(move || device.with(|d| icon_for(&d.kind)))
            />
            <a class="grow" href=format!("#device/{mac}")>
                <b>{move || device.with(|d| d.name.clone())}</b>
                <span class="sub">{sub}</span>
            </a>
            <span class="more-facts">
            <Show when=move || device.with(|d| d.is_new)>
                <Tag text="New" kind="new" />
            </Show>
            <Show when=move || is_blocked.get()>
                <Tag text="Blocked" kind="bad" />
            </Show>
            <Show when=move || device.with(|d| d.held == Held::Paused)>
                <Tag text="Paused" kind="bad" />
            </Show>
            <Show when=move || device.with(|d| d.held == Held::Slowed)>
                <Tag text="Slowed" />
            </Show>
            <MediumTag device=device />
            <span class="rate">
                {move || {
                    device.with(|d| match sort.get().as_str() {
                        "today" => fmt::size(d.today.total()),
                        "period" => fmt::size(d.period.total()),
                        _ if d.online => fmt::rate(d.down),
                        _ => String::new(),
                    })
                }}
            </span>
            </span>
            <Switch
                label=move || format!("Internet access for {}", device.with(|d| d.name.clone()))
                on=Signal::derive(move || !is_blocked.get())
                toggle=Callback::new(move |()| toggle_block(&toggle_mac))
                attr:data-act="toggle-block"
                attr:data-mac=mac.clone()
            />
        </div>
    }
}

/// How a device is connected. On Wi-Fi it carries signal bars.
#[component]
fn MediumTag(device: Memo<Device>) -> impl IntoView {
    let level = Memo::new(move |_| device.with(|d| d.signal_dbm.filter(|_| d.online && wireless(d)).map(signal)));
    view! {
        <span class="tag">
            {move || {
                level.get().map(|(bars, word)| {
                    view! {
                        <span class="signal" data-bars=bars.to_string() role="img" aria-label=format!("Signal {word}") title=format!("Signal {word}")>
                            <i></i><i></i><i></i>
                        </span>
                    }
                })
            }}
            {move || device.with(medium_word)}
        </span>
    }
}
