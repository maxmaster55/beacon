//! The overview: the story, the mascot's card, live figures, who is using
//! the most, the connections and the history chart.

use std::collections::{HashMap, HashSet, VecDeque};

use beacon_proto::net::{ClientMsg, DeviceRole, Fallback, FileKind, Medium, Probe, Role, TunnelState, TunnelUse, LAN_BRIDGE, TUNNEL_IFACE};
use beacon_proto::{Level, Range};
use leptos::prelude::*;
use weaver_layout::DragReorder;

use crate::fmt;
use crate::mascot::{self, LiveMascot};
use crate::motion::{self, Spring};
use crate::pages::devices::{icon_for, medium_word, shape_of};
use crate::pages::settings::budget;
use crate::store::store;
use crate::ui::chart::{HistoryChart, Metric};
use crate::ui::controls::Switch;
use crate::ui::events::EventList;
use crate::ui::{Blob, Filters, Icon, Stat};

const EQ_BARS: usize = 14;
const TALKERS: usize = 5;
/// How long a device stays listed after it stops using the internet.
const TALKER_LINGER_MS: f64 = 15_000.0;
/// How much more a device outside the list must use to replace one in it.
const TALKER_STICKINESS: f64 = 1.25;
const WIDGETS_KEY: &str = "beacon-widgets";
/// The widgets there were when the list was saved, so that one added since
/// can join a list saved before it existed.
const KNOWN_KEY: &str = "beacon-widgets-known";
/// What a list saved before Beacon remembered what it offered knew.
const FIRST_WIDGETS: &[&str] = &[
    "figures",
    "talkers",
    "links",
    "dns_shield",
    "dhcp_pool",
    "wifi_ap",
    "firewall",
    "lookups",
    "history",
    "quick_actions",
    "vpn",
    "activity",
];

const ALL_WIDGETS: &[(&str, &str)] = &[
    ("figures", "Key figures"),
    ("talkers", "Using the most right now"),
    ("links", "Connections"),
    ("dns_shield", "DNS shield"),
    ("dhcp_pool", "Addresses at home"),
    ("wifi_ap", "Access points and Wi-Fi"),
    ("firewall", "Firewall and forwards"),
    ("lookups", "Latest lookups"),
    ("history", "History"),
    ("quick_actions", "Quick actions"),
    ("vpn", "VPN"),
    ("budget", "Data budget"),
    ("activity", "Recent activity"),
];

const DEFAULT_WIDGETS: &[&str] = &[
    "figures",
    "talkers",
    "links",
    "dns_shield",
    "dhcp_pool",
    "wifi_ap",
    "firewall",
    "history",
    "quick_actions",
    "budget",
    "activity",
];

fn read_list(key: &str) -> Option<Vec<String>> {
    let raw = window().local_storage().ok().flatten()?.get_item(key).ok().flatten()?;
    serde_json::from_str(&raw).ok()
}

fn write_list<T: serde::Serialize>(key: &str, list: &[T]) {
    if let Some(storage) = window().local_storage().ok().flatten() {
        if let Ok(json) = serde_json::to_string(list) {
            let _ = storage.set_item(key, &json);
        }
    }
}

/// The saved layout, with any default widget that is new since it was saved.
fn load_widgets() -> Vec<String> {
    let Some(mut list) = read_list(WIDGETS_KEY) else {
        return DEFAULT_WIDGETS.iter().map(|s| (*s).to_owned()).collect();
    };
    let known = read_list(KNOWN_KEY).unwrap_or_else(|| FIRST_WIDGETS.iter().map(|s| (*s).to_owned()).collect());
    let added: Vec<String> = DEFAULT_WIDGETS
        .iter()
        .filter(|id| !known.iter().any(|k| k == *id) && !list.iter().any(|w| w == *id))
        .map(|id| (*id).to_owned())
        .collect();
    if !added.is_empty() || known.iter().map(String::as_str).ne(ALL_WIDGETS.iter().map(|(id, _)| *id)) {
        list.extend(added);
        save_widgets(&list);
    }
    list
}

fn save_widgets(list: &[String]) {
    write_list(WIDGETS_KEY, list);
    let known: Vec<&str> = ALL_WIDGETS.iter().map(|(id, _)| *id).collect();
    write_list(KNOWN_KEY, &known);
}

fn full_width_widget(id: &str) -> bool {
    matches!(id, "figures" | "history" | "activity")
}

fn widget_label(id: &str) -> &'static str {
    ALL_WIDGETS
        .iter()
        .find(|&&(k, _)| k == id)
        .map_or("Widget", |&(_, l)| l)
}

#[component]
pub fn Overview() -> impl IntoView {
    let active = RwSignal::new(load_widgets());
    let customizing = RwSignal::new(false);
    let flip = motion::FlipGroup::watch("widgets-grid", "data-widget");
    let reorder = StoredValue::new(DragReorder::<String>::new());

    let has = move |id: &'static str| active.with(|list| list.iter().any(|w| w == id));
    let toggle = move |id: &'static str| {
        active.update(|list| {
            if let Some(pos) = list.iter().position(|w| w == id) {
                list.remove(pos);
            } else {
                list.push(id.to_owned());
            }
            save_widgets(list);
        });
    };
    let dragging = RwSignal::new(None::<String>);
    let shift = move |id: String, dir: isize| {
        active.update(|list| {
            if let Some(pos) = list.iter().position(|w| *w == id) {
                let next = (pos as isize + dir).clamp(0, list.len().saturating_sub(1) as isize) as usize;
                if next != pos {
                    let item = list.remove(pos);
                    list.insert(next, item);
                    save_widgets(list);
                }
            }
        });
    };

    view! {
        <div class="page" data-page="overview">
            <Alerts />
            <div class="row">
                <Hero customizing=customizing />
                <SpeedCard />
            </div>
            <Show when=move || customizing.get()>
                <section class="panel enter" aria-label="Customize widgets">
                    <div class="panel-head">
                        <h2>"Customize this page"</h2>
                        <div class="actions">
                            <button
                                class="more"
                                type="button"
                                on:click=move |_| {
                                    let all: Vec<String> = ALL_WIDGETS.iter().map(|(k, _)| (*k).to_owned()).collect();
                                    save_widgets(&all);
                                    active.set(all);
                                }
                            >
                                "Show all"
                            </button>
                            <button
                                class="more"
                                type="button"
                                on:click=move |_| {
                                    let def: Vec<String> = DEFAULT_WIDGETS.iter().map(|k| (*k).to_owned()).collect();
                                    save_widgets(&def);
                                    active.set(def);
                                }
                            >
                                "Reset"
                            </button>
                            <button class="primary small" type="button" on:click=move |_| customizing.set(false)>
                                "Done"
                            </button>
                        </div>
                    </div>
                    <p class="note">"Press a name to show or hide it. Move a widget with its buttons, or drag it with a mouse."</p>
                    <div class="filters" role="group" aria-label="Available widgets">
                        {ALL_WIDGETS
                            .iter()
                            .map(|(id, label)| {
                                let id = *id;
                                let label = *label;
                                view! {
                                    <button
                                        class="filter"
                                        type="button"
                                        aria-pressed=move || has(id).to_string()
                                        on:click=move |_| toggle(id)
                                    >
                                        {label}
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                </section>
            </Show>
            <Show when=move || active.with(Vec::is_empty) && !customizing.get()>
                <section class="panel enter" aria-label="Widgets">
                    <p class="empty">"Nothing is shown here. Choose what you want to see on this page."</p>
                    <div class="actions">
                        <button class="primary" type="button" on:click=move |_| customizing.set(true)>"Choose widgets"</button>
                    </div>
                </section>
            </Show>
            <div class="row" id="widgets-grid" hidden=move || active.with(Vec::is_empty)>
                <For each=move || active.get() key=|id| id.clone() let:id>
                    {
                        let slot_class = if full_width_widget(&id) {
                            "widget-slot full"
                        } else {
                            "widget-slot half"
                        };
                        let id_drag = id.clone();
                        let id_over = id.clone();
                        let id_active = id.clone();
                        let id_up = id.clone();
                        let id_down = id.clone();
                        let id_hide = id.clone();
                        let label = widget_label(&id);
                        let body = match id.as_str() {
                            "figures" => Figures().into_any(),
                            "talkers" => Talkers().into_any(),
                            "links" => Links().into_any(),
                            "dns_shield" => DnsShieldWidget().into_any(),
                            "dhcp_pool" => DhcpPoolWidget().into_any(),
                            "wifi_ap" => WifiApWidget().into_any(),
                            "firewall" => FirewallWidget().into_any(),
                            "lookups" => LookupsWidget().into_any(),
                            "history" => History().into_any(),
                            "quick_actions" => QuickActionsWidget().into_any(),
                            "vpn" => VpnWidget().into_any(),
                            "budget" => BudgetWidget().into_any(),
                            "activity" => view! {
                                <section class="panel enter" style="--i:7" aria-label="Recent activity">
                                    <div class="panel-head">
                                        <h2>"Recent activity"</h2>
                                        <a class="more" href="#activity">"See all"</a>
                                    </div>
                                    <EventList id="events-recent" limit=4 empty_id="events-recent-empty" />
                                </section>
                            }
                            .into_any(),
                            _ => ().into_any(),
                        };
                        view! {
                            <div
                                class=slot_class
                                class:dragging=move || dragging.with(|d| d.as_deref() == Some(id_active.as_str()))
                                data-widget=id.clone()
                                // Only then: at other times a drag selects text.
                                draggable=move || customizing.get().to_string()
                                on:dragstart=move |_| {
                                    dragging.set(Some(id_drag.clone()));
                                    reorder.update_value(|r| r.start(id_drag.clone()));
                                }
                                on:dragover=move |ev| {
                                    ev.prevent_default();
                                    let now = js_sys::Date::now();
                                    if !reorder.with_value(|r| r.can_consider(&id_over, now)) {
                                        return;
                                    }
                                    // Where the widgets are laid out, to tell which one the pointer is over.
                                    let rects = flip.measure();
                                    let (px, py) = flip.local(f64::from(ev.client_x()), f64::from(ev.client_y()));
                                    active.update(|list| {
                                        reorder.update_value(|r| {
                                            if r.reorder(list, &id_over, &rects, px, py, now) {
                                                save_widgets(list);
                                            }
                                        });
                                    });
                                }
                                on:drop=move |ev| {
                                    ev.prevent_default();
                                    dragging.set(None);
                                    reorder.update_value(DragReorder::end);
                                }
                                on:dragend=move |_| {
                                    dragging.set(None);
                                    reorder.update_value(DragReorder::end);
                                }
                            >
                                <Show when=move || customizing.get()>
                                    <div class="widget-bar">
                                        <b>{label}</b>
                                        <div class="actions">
                                            <button
                                                class="more"
                                                type="button"
                                                aria-label="Move widget earlier"
                                                on:click={
                                                    let id_up = id_up.clone();
                                                    move |_| shift(id_up.clone(), -1)
                                                }
                                            >
                                                "← Move"
                                            </button>
                                            <button
                                                class="more"
                                                type="button"
                                                aria-label="Move widget later"
                                                on:click={
                                                    let id_down = id_down.clone();
                                                    move |_| shift(id_down.clone(), 1)
                                                }
                                            >
                                                "Move →"
                                            </button>
                                            <button
                                                class="more"
                                                type="button"
                                                on:click={
                                                    let id_hide = id_hide.clone();
                                                    move |_| {
                                                        active.update(|list| {
                                                            list.retain(|w| *w != id_hide);
                                                            save_widgets(list);
                                                        });
                                                    }
                                                }
                                            >
                                                "Hide"
                                            </button>
                                        </div>
                                    </div>
                                </Show>
                                {body}
                            </div>
                        }
                    }
                </For>
            </div>
        </div>
    }
}

/// The headline and the line under it: how things are, in words.
fn story() -> (String, String) {
    let store = store();
    if store.away.get() {
        let status = if store.ever_online.get() {
            "Trying again. If you just applied a change, the earlier settings come back within a minute."
        } else {
            "Check that beacond is running. Trying again."
        };
        return ("Can't reach the router.".into(), status.into());
    }
    if !store.entered.get() {
        return ("Waking up…".into(), "Connecting to the router.".into());
    }
    // The settings in use, not the draft.
    let (confirming, who, fallback) =
        store.staged.with(|s| (s.confirm.is_some(), s.applied.tunnel.who, s.applied.tunnel.fallback));
    store.snap.with(|snap| {
        let internet = &snap.internet;
        let online = snap.devices.iter().filter(|d| d.online).count();
        // Those listed above it, not a visitor's phone that has left again.
        let fresh = snap.open_alerts().filter(|a| a.key.starts_with("new:")).count();
        if snap.has_alert("setup") {
            (
                "Let's set this router up.".into(),
                "Choose the internet port and a home port in Settings, then apply. Until then Beacon only watches.".into(),
            )
        } else if !internet.up {
            (
                "The internet is down.".into(),
                format!(
                    "{} still connected at home. Check the cable to your provider.",
                    if online == 1 { "1 device is".to_owned() } else { format!("{online} devices are") }
                ),
            )
        } else if confirming {
            (
                "Keep the new settings?".into(),
                "They are running now. Press Keep below, or they are undone when the minute is up.".into(),
            )
        } else if snap.tunnel.state == TunnelState::Down && fallback == Fallback::Block && who == TunnelUse::Everyone {
            (
                "The remote server is not answering.".into(),
                "Your own connection works, but nothing goes out without the server. Beacon keeps trying.".into(),
            )
        } else {
            let headline = match online {
                0 => "Online. Nobody is home.".to_owned(),
                1 => "Online. One device is home.".to_owned(),
                // Held together, so a line never ends on the number.
                n => format!("Online. {n}\u{a0}devices are home."),
            };
            let mut status = match internet.latency_ms {
                Some(ms) => format!("The internet answers in {ms:.0} ms."),
                None => "The internet is connected.".to_owned(),
            };
            if snap.tunnel.state == TunnelState::Up {
                status.push_str(match who {
                    TunnelUse::Everyone => " Your home goes out through the remote server.",
                    TunnelUse::Chosen => " The devices you chose go out through the remote server.",
                });
            }
            // Not "nothing needs you" beside a list of things that do.
            let problems = snap.open_alerts().filter(|a| !a.key.starts_with("new:")).count();
            status.push_str(match (problems, fresh) {
                (0, 0) => " Nothing needs you.",
                (0, 1) => " One device you have not seen before has joined.",
                (0, _) => " Some devices you have not seen before have joined.",
                (1, _) => " One thing needs a look.",
                _ => " A few things need a look.",
            });
            (headline, status)
        }
    })
}

#[component]
fn Hero(customizing: RwSignal<bool>) -> impl IntoView {
    let store = store();
    let story = Memo::new(move |_| story());
    let host = move || store.snap.with(|s| if s.host.is_empty() { "Beacon".to_owned() } else { s.host.clone() });
    let uptime = move || store.snap.with(|s| s.uptime_secs);
    let address = move || store.snap.with(|s| s.internet.address.clone());
    view! {
        <section
            class="hero"
            id="hero"
            on:pointerenter=move |_| mascot::listen(true)
            on:pointerleave=move |_| mascot::listen(false)
        >
            <div class="hero-text">
                <div class="chips">
                    <span class="chip solid"><span class="live" aria-hidden="true"></span><span id="host">{host}</span></span>
                    <span class="chip" id="uptime" hidden=move || uptime() < 60>
                        {move || format!("Up {}", fmt::duration(uptime()))}
                    </span>
                    <span class="chip" id="wan-address" hidden=move || address().is_empty()>
                        {move || format!("Internet {}", address())}
                    </span>
                    <button
                        class="chip"
                        class:solid=move || customizing.get()
                        type="button"
                        id="customize"
                        aria-pressed=move || customizing.get().to_string()
                        on:click=move |_| customizing.update(|v| *v = !*v)
                    >
                        <Icon name="sliders-horizontal" />
                        "Customize"
                    </button>
                    <span class="chip" id="demo" hidden=move || !store.demo.get()>"Simulated network"</span>
                </div>
                <h1 id="headline">{move || story.get().0}</h1>
                <p id="status">{move || story.get().1}</p>
            </div>
            <div class="mascot-wrap">
                <LiveMascot />
                <span class="ground" aria-hidden="true"></span>
            </div>
        </section>
    }
}

/// Speed now, rolling, and the last half minute as bars.
#[component]
fn SpeedCard() -> impl IntoView {
    let store = store();
    let megabits = Memo::new(move |_| store.snap.with(|s| s.internet.down * 8.0 / 1e6));
    let down = Spring::follow(0.0, "default", move || megabits.get());
    let figure = move || {
        // Below 1 Mb/s the figure reads better in kb/s.
        let m = down.get().max(0.0);
        if m < 1.0 {
            (format!("{:.0}", m * 1000.0), "kb/s")
        } else {
            let digits = if m < 10.0 { 1 } else { 0 };
            (format!("{m:.digits$}"), "Mb/s")
        }
    };
    let bars: Vec<Spring> = (0..EQ_BARS).map(|_| Spring::new(0.04, "expressive")).collect();
    let recent = StoredValue::new(VecDeque::<f64>::new());
    {
        let bars = bars.clone();
        Effect::new(move |_| {
            // One sample per snapshot.
            store.snap.track();
            let value = megabits.get_untracked();
            recent.update_value(|r| {
                r.push_back(value);
                while r.len() > EQ_BARS {
                    r.pop_front();
                }
            });
            recent.with_value(|r| {
                let peak = r.iter().copied().fold(1.0f64, f64::max);
                let offset = EQ_BARS - r.len();
                for (index, bar) in bars.iter().enumerate() {
                    let value = index
                        .checked_sub(offset)
                        .and_then(|i| r.get(i))
                        .map_or(0.04, |v| 0.06 + 0.94 * v / peak);
                    bar.to(value);
                }
            });
        });
    }
    let up_rate = Spring::follow(0.0, "default", move || store.snap.with(|s| s.internet.up_rate));
    let going_up = move || format!("{} going up", fmt::rate(up_rate.get().max(0.0)));
    view! {
        <section class="cpu enter" style="--i:1" aria-label="Internet speed right now">
            <div class="card-head"><span>"Downloading"</span><span id="up-text">{going_up}</span></div>
            <div class="cpu-num">
                <span id="down-num">{move || figure().0}</span>
                <small id="down-unit">{move || figure().1}</small>
            </div>
            <div class="eq" id="eq" aria-hidden="true">
                {bars
                    .into_iter()
                    .map(|bar| {
                        view! { <span style:transform=move || format!("scaleY({:.3})", bar.get().clamp(0.02, 1.2))></span> }
                    })
                    .collect_view()}
            </div>
        </section>
    }
}

/// The four figures under the hero.
#[component]
fn Figures() -> impl IntoView {
    let store = store();
    let snap = store.snap;
    let online = Memo::new(move |_| snap.with(|s| s.devices.iter().filter(|d| d.online).count()));
    let devices = Spring::follow(0.0, "default", move || online.get() as f64);
    let share = Memo::new(move |_| snap.with(|s| fmt::fraction(s.dns.blocked, s.dns.queries)));
    let blocked = Spring::follow(0.0, "default", move || share.get() * 100.0);
    let bar = Spring::follow(0.0, "default", move || share.get());
    let latency_ms = Memo::new(move |_| snap.with(|s| s.internet.latency_ms));
    let latency = Spring::follow(0.0, "default", move || latency_ms.get().unwrap_or(0.0) as f64);
    let used = Memo::new(move |_| {
        let used = snap.with(|s| s.internet.today_down + s.internet.today_up) as f64;
        if used >= fmt::GB {
            (used / fmt::GB, "GB")
        } else {
            (used / fmt::MB, "MB")
        }
    });
    let today = Spring::follow(0.0, "default", move || used.get().0);

    let wireless = move || {
        snap.with(|s| {
            s.devices
                .iter()
                .filter(|d| d.online && matches!(d.medium, Medium::Wifi2 | Medium::Wifi5))
                .count()
        })
    };
    let setup = move || snap.with(|s| s.has_alert("setup"));
    view! {
        <section class="stats" aria-label="Network">
            <a class="stat s1 enter" style="--i:2" href="#devices">
                <div class="stat-label">"Devices"</div>
                <div class="stat-num">
                    <span id="dev-num">{move || format!("{:.0}", devices.get().max(0.0))}</span>
                    <small id="dev-of">{move || format!("of {} known", snap.with(|s| s.devices.len()))}</small>
                </div>
                <div class="stat-foot" id="dev-foot">
                    {move || format!("{} on Wi-Fi, {} on cable", wireless(), online.get() - wireless().min(online.get()))}
                </div>
            </a>
            <a class="stat s2 enter" style="--i:3" href="#settings/dns">
                <div class="stat-label">"Ads and trackers blocked"</div>
                <div class="stat-num">
                    <span id="block-num">{move || format!("{:.0}", blocked.get().max(0.0))}</span>
                    <small id="block-of">{move || format!("% of {} lookups", snap.with(|s| fmt::count(s.dns.queries)))}</small>
                </div>
                <div class="meter">
                    <div class="meter-fill" id="block-bar" style:transform=move || fmt::filled(bar.get().max(0.0))></div>
                </div>
            </a>
            <Stat tone="s3 enter" label="Latency">
                <div class="stat-num">
                    <span id="lat-num">
                        {move || match latency_ms.get() {
                            Some(_) if latency.get() > 0.05 => format!("{:.0}", latency.get()),
                            _ => "–".to_owned(),
                        }}
                    </span>
                    <small id="lat-unit">{move || if latency_ms.get().is_some() { "ms" } else { "" }}</small>
                </div>
                <div class="stat-foot" id="lat-foot">
                    {move || {
                        if latency_ms.get().is_none() && !setup() {
                            "No answer to the last ping".to_owned()
                        } else {
                            format!("{:.0}% of pings lost in the last hour", snap.with(|s| s.internet.loss))
                        }
                    }}
                </div>
            </Stat>
            <Stat tone="s4 enter" label="Used today">
                <div class="stat-num">
                    <span id="today-num">
                        {move || {
                            let v = today.get().max(0.0);
                            let digits = if v < 100.0 { 1 } else { 0 };
                            format!("{v:.digits$}")
                        }}
                    </span>
                    <small id="today-unit">{move || used.get().1}</small>
                </div>
                <div class="stat-foot" id="today-foot">
                    {move || {
                        snap.with(|s| {
                            let mut foot =
                                format!("{} down, {} up", fmt::size(s.internet.today_down), fmt::size(s.internet.today_up));
                            if let Some(budget) = &s.budget {
                                let left = fmt::size(budget.allowance.saturating_sub(budget.used));
                                foot.push_str(&format!(" · {left} left this period"));
                            }
                            foot
                        })
                    }}
                </div>
            </Stat>
        </section>
    }
}

/// What needs the person, worst first. More than one folds into a single
/// line, so a busy day does not push the page away.
#[component]
fn Alerts() -> impl IntoView {
    let store = store();
    let expanded = RwSignal::new(false);
    // Memos, so a snapshot that changes none of this leaves the markup alone.
    let keys = Memo::new(move |_| {
        store.snap.with(|s| s.open_alerts().map(|a| a.key.clone()).collect::<Vec<_>>())
    });
    let critical = Memo::new(move |_| store.snap.with(|s| s.open_alerts().any(|a| a.level == Level::Critical)));
    let folds = Memo::new(move |_| keys.with(|keys| keys.len() > 1));
    let listed = move || !folds.get() || expanded.get();
    // Said aloud once, when a problem turns up or gets worse while the page
    // is open.
    let news = RwSignal::new(String::new());
    let levels = Memo::new(move |_| {
        store.snap.with(|s| s.open_alerts().map(|a| (a.key.clone(), a.level)).collect::<HashMap<_, _>>())
    });
    Effect::new(move |before: Option<HashMap<String, Level>>| {
        let now = levels.get();
        if let Some(before) = before.filter(|_| store.entered.get_untracked()) {
            let fresh: Vec<String> = store.snap.with_untracked(|s| {
                s.open_alerts()
                    .filter(|a| before.get(&a.key).is_none_or(|level| a.level > *level))
                    .map(|a| a.text.clone())
                    .collect()
            });
            // Emptied otherwise, or the same words would not be said again.
            news.set(fresh.join(" "));
        }
        now
    });
    view! {
        <p class="sr" role="status">{move || news.get()}</p>
        <section class="alerts" id="alerts" aria-label="Needs you" hidden=move || keys.with(Vec::is_empty)>
            <Show when=move || folds.get()>
                <div class="alert" class:critical=move || critical.get() id="alerts-sum">
                    <Icon name="bell" />
                    <span class="grow">{move || keys.with(|keys| alerts_in_words(keys))}</span>
                    <span class="actions">
                        <button
                            class="more"
                            type="button"
                            data-act="unfold"
                            aria-expanded=move || expanded.get().to_string()
                            on:click=move |_| expanded.update(|v| *v = !*v)
                        >
                            {move || if expanded.get() { "Show fewer" } else { "Show all" }}
                        </button>
                        <button
                            class="more"
                            type="button"
                            data-act="dismiss-all"
                            on:click=move |_| {
                                expanded.set(false);
                                store.dismiss_alerts(keys.get_untracked());
                            }
                        >
                            "Dismiss all"
                        </button>
                    </span>
                </div>
            </Show>
            <Show when=listed>
                <For each=move || keys.get() key=|key| key.clone() let:key>
                    <Alert key=key />
                </For>
            </Show>
        </section>
    }
}

/// "2 problems and 1 new device".
fn alerts_in_words(keys: &[String]) -> String {
    let new = keys.iter().filter(|key| key.starts_with("new:")).count();
    let count = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let devices = count(new, "new device", "new devices");
    match keys.len() - new {
        0 => format!("{devices} joined."),
        n if new == 0 => format!("{} to look at.", count(n, "thing", "things")),
        n => format!("{} to look at, and {devices}.", count(n, "thing", "things")),
    }
}

#[component]
fn Alert(key: String) -> impl IntoView {
    let store = store();
    let alert = Memo::new({
        let key = key.clone();
        move |_| store.snap.with(|s| s.alerts.iter().find(|a| a.key == key).map(|a| (a.level, a.text.clone())))
    });
    let level = move || alert.with(|a| a.as_ref().map_or(Level::Info, |a| a.0));
    let class = move || match level() {
        Level::Critical => "alert critical",
        Level::Warn => "alert",
        Level::Info => "alert info",
    };
    let icon = Signal::derive(move || match level() {
        Level::Critical => "octagon-alert",
        Level::Warn => "triangle-alert",
        Level::Info => "info",
    });
    let link = |href: String, text: &'static str| view! { <a class="more" href=href>{text}</a> }.into_any();
    let (id, mac) = (key.clone(), key.strip_prefix("new:").map(str::to_owned));
    let ways = if let Some(mac) = mac.clone() {
        let key = key.clone();
        view! {
            {link(format!("#device/{mac}"), "Look at it")}
            <button
                class="more"
                type="button"
                data-act="block"
                on:click=move |_| {
                    let name = store.device(&mac).map(|d| d.name).unwrap_or_default();
                    store.edit(|draft| draft.rule_mut(&mac).blocked = true);
                    if !store.online.get_untracked() {
                        return;
                    }
                    store.request(ClientMsg::DismissAlerts { keys: vec![key.clone()] });
                    store.say(&format!("{name} will be blocked once you apply."));
                }
            >
                "Block"
            </button>
        }
            .into_any()
    } else if key == "setup" {
        link("#settings/internet".into(), "Open Settings")
    } else if key.starts_with("budget") {
        link("#settings/budget".into(), "Data budget")
    } else if key == "tunnel" {
        link("#settings/server".into(), "Remote server")
    } else {
        ().into_any()
    };
    view! {
        <div class=class data-alert=id>
            <Icon name=icon />
            <span class="grow">{move || alert.with(|a| a.as_ref().map(|a| a.1.clone()).unwrap_or_default())}</span>
            <span class="actions">
                {ways}
                <button
                    class="more"
                    type="button"
                    data-act="dismiss"
                    on:click=move |_| store.dismiss_alerts(vec![key.clone()])
                >
                    {if mac.is_some() { "It is fine" } else { "Dismiss" }}
                </button>
            </span>
        </div>
    }
}

/// Who is using the most right now. A device keeps its row for as long as
/// it is listed: the row moves when the ranking changes, and only appears
/// or fades out when the device joins or leaves the list.
#[component]
fn Talkers() -> impl IntoView {
    let store = store();
    motion::FlipGroup::watch("talkers", "data-device");
    let listed = motion::Presence::new();
    // When each device last used the internet.
    let seen_at = StoredValue::new(HashMap::<String, f64>::new());

    Effect::new(move |_| {
        let now = js_sys::Date::now();
        let next = store.snap.with(|s| {
            let online: HashSet<&str> = s.devices.iter().filter(|d| d.online).map(|d| d.mac.as_str()).collect();
            // Each candidate's address, what it uses now, and when it last used anything.
            let mut candidates: Vec<(String, f64, f64)> = Vec::new();
            seen_at.update_value(|seen| {
                seen.retain(|mac, at| online.contains(mac.as_str()) && now - *at < TALKER_LINGER_MS);
                for d in s.devices.iter().filter(|d| d.online) {
                    let rate = d.down + d.up;
                    if rate > 1000.0 {
                        seen.insert(d.mac.clone(), now);
                    }
                    if let Some(&at) = seen.get(&d.mac) {
                        candidates.push((d.mac.clone(), rate, at));
                    }
                }
            });
            let busiest_first = |a: &(String, f64, f64), b: &(String, f64, f64)| {
                b.1.total_cmp(&a.1).then_with(|| b.2.total_cmp(&a.2)).then_with(|| a.0.cmp(&b.0))
            };
            // Who is listed: a device already shown is only replaced by one
            // using clearly more, so two that are close do not keep trading places.
            let mut weighted: Vec<_> = candidates
                .into_iter()
                .map(|(mac, rate, at)| {
                    let weight = if listed.is_listed(&mac) { rate * TALKER_STICKINESS } else { rate };
                    ((mac, rate, at), weight)
                })
                .collect();
            weighted.sort_by(|(a, a_weight), (b, b_weight)| b_weight.total_cmp(a_weight).then_with(|| busiest_first(a, b)));
            weighted.truncate(TALKERS);
            // The order they are listed in.
            weighted.sort_by(|(a, _), (b, _)| busiest_first(a, b));
            weighted.into_iter().map(|((mac, ..), _)| mac).collect::<Vec<_>>()
        });
        listed.show(next);
    });

    let busiest = listed.rows();
    let top = Memo::new(move |_| {
        busiest.with(|list| {
            list.iter()
                .filter_map(|mac| store.snap.with(|s| s.devices.iter().find(|d| d.mac == *mac).map(|d| d.down + d.up)))
                .fold(1000.0_f64, f64::max)
        })
    });
    view! {
        <section class="panel grow3 enter" style="--i:4" aria-label="Using the most right now">
            <div class="panel-head">
                <h2>"Using the most right now"</h2>
                <a class="more" href="#devices">"All devices"</a>
            </div>
            <div class="list" id="talkers">
                <For each=move || busiest.get() key=|mac| mac.clone() let:mac>
                    {
                        let shape = shape_of(&mac);
                        let mac_dev = mac.clone();
                        let device = Memo::new(move |_| {
                            store.snap.with(|s| s.devices.iter().find(|d| d.mac == mac_dev).cloned())
                        });
                        let read = move |f: fn(&beacon_proto::net::Device) -> String| {
                            move || device.with(|d| d.as_ref().map(f).unwrap_or_default())
                        };
                        let width = move || {
                            let used = device.with(|d| d.as_ref().map_or(0.0, |d| d.down + d.up));
                            (used / top.get()).clamp(0.02, 1.0)
                        };
                        let bar_spring = Spring::follow(0.02, "default", width);
                        let rate_spring = Spring::follow(0.0, "default", move || {
                            device.with(|d| d.as_ref().map_or(0.0, |d| d.down))
                        });
                        let icon = Signal::derive(move || device.with(|d| icon_for(d.as_ref().map_or("", |d| &d.kind))));
                        let mac_leave = mac.clone();
                        let is_leaving = move || listed.is_leaving(&mac_leave);
                        view! {
                            <a class="item" data-device=mac.clone() class:leaving=is_leaving href=format!("#device/{mac}")>
                                <Blob index=shape lively=true icon=icon />
                                <span class="grow">
                                    <b>{read(|d| d.name.clone())}</b>
                                    <span class="sub">{read(|d| format!("{} · {}", d.ip, medium_word(d)))}</span>
                                </span>
                                <span class="bar" aria-hidden="true">
                                    <i style:transform=move || fmt::filled(bar_spring.get().max(0.02))></i>
                                </span>
                                <span class="rate">{move || fmt::rate(rate_spring.get().max(0.0))}</span>
                            </a>
                        }
                    }
                </For>
            </div>
            <p class="empty" id="talkers-empty" hidden=move || !busiest.with(Vec::is_empty)>
                "No device is using the internet right now."
            </p>
        </section>
    }
}

/// The connections, by the part each plays.
#[component]
fn Links() -> impl IntoView {
    let store = store();
    let names = move || {
        store.snap.with(|s| s.links.iter().filter(|l| l.role != Role::Other && l.name != TUNNEL_IFACE).map(|l| l.name.clone()).collect::<Vec<_>>())
    };
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="Connections">
            <h2>"Connections"</h2>
            <div class="list" id="links">
                <ServerLink />
                <For each=names key=|name| name.clone() let:name>
                    {
                        let link = Memo::new(move |_| store.snap.with(|s| s.links.iter().find(|l| l.name == name).cloned()));
                        let words = move || {
                            link.with(|link| {
                                let Some(link) = link else { return Default::default() };
                                let (title, tag) = match link.role {
                                    Role::Internet => ("Internet", if link.up { "Up" } else { "Down" }),
                                    Role::Home if link.name == LAN_BRIDGE => ("Home network", "Bridge"),
                                    Role::Home => ("Home port", if link.up { "Connected" } else { "No cable" }),
                                    Role::Wifi => ("Wi-Fi", if link.up { "On air" } else { "Off" }),
                                    Role::Guest => ("Guest Wi-Fi", if link.up { "On air" } else { "Off" }),
                                    Role::Vpn => ("VPN", "WireGuard"),
                                    Role::Other => ("", ""),
                                };
                                let mut detail = link.name.clone();
                                if let Some(speed) = link.speed_mbit.filter(|_| link.up) {
                                    if speed >= 1000 {
                                        detail.push_str(&format!(" · {} Gb/s", speed / 1000));
                                    } else {
                                        detail.push_str(&format!(" · {speed} Mb/s"));
                                    }
                                }
                                if !link.address.is_empty() {
                                    detail.push_str(&format!(" · {}", link.address));
                                }
                                let class = match (link.role, link.up) {
                                    (Role::Internet, true) => "tag on",
                                    (Role::Internet, false) => "tag bad",
                                    _ => "tag",
                                };
                                (title, tag, detail, link.up, class)
                            })
                        };
                        view! {
                            <div class="item">
                                <span class=move || if words().3 { "dot" } else { "dot off" }></span>
                                <span class="grow">
                                    <b>{move || words().0}</b>
                                    <span class="sub">{move || words().2}</span>
                                </span>
                                <span class=move || words().4>{move || words().1}</span>
                            </div>
                        }
                    }
                </For>
                <Show when=move || names().is_empty()>
                    <p class="empty">"No network ports have a part to play yet."</p>
                </Show>
            </div>
        </section>
    }
}

/// The remote server, among the connections while it is in use.
#[component]
fn ServerLink() -> impl IntoView {
    let store = store();
    let tunnel = Memo::new(move |_| store.snap.with(|s| s.tunnel.clone()));
    let state = move || tunnel.with(|t| t.state);
    let detail = move || {
        let host = store.staged.with(|s| s.applied.tunnel.host.clone());
        match tunnel.with(|t| t.latency_ms) {
            Some(ms) => format!("{host} · {ms:.0} ms"),
            None => host,
        }
    };
    view! {
        <Show when=move || state() != TunnelState::Off>
            <a class="item" href="#settings/server">
                <span class=move || if state() == TunnelState::Up { "dot" } else { "dot off" }></span>
                <span class="grow">
                    <b>"Remote server"</b>
                    <span class="sub">{detail}</span>
                </span>
                <span class=move || if state() == TunnelState::Up { "tag on" } else { "tag" }>
                    {move || match state() {
                        TunnelState::Up => "Up",
                        TunnelState::Down => "Not answering",
                        TunnelState::Connecting | TunnelState::Off => "Connecting",
                    }}
                </span>
            </a>
        </Show>
    }
}

#[component]
fn History() -> impl IntoView {
    let store = store();
    let metric = RwSignal::new(Metric::Speed);
    let metrics = vec![
        ("speed".to_owned(), "Speed".to_owned()),
        ("latency".to_owned(), "Latency".to_owned()),
        ("devices".to_owned(), "Devices".to_owned()),
    ];
    let ranges = vec![
        ("hour".to_owned(), "1 hour".to_owned()),
        ("day".to_owned(), "24 hours".to_owned()),
        ("week".to_owned(), "7 days".to_owned()),
    ];
    let metric_word = Signal::derive(move || {
        match metric.get() {
            Metric::Speed => "speed",
            Metric::Latency => "latency",
            Metric::Devices => "devices",
        }
        .to_owned()
    });
    let range_word = Signal::derive(move || {
        match store.hist_range.get() {
            Range::Hour => "hour",
            Range::Day => "day",
            Range::Week => "week",
        }
        .to_owned()
    });
    // Ask as soon as the overview opens, not only on the next snapshot.
    Effect::new(move |_| store.refresh_history(false));
    view! {
        <section class="panel enter" style="--i:6" aria-label="History">
            <div class="panel-head">
                <h2>"History"</h2>
                <div class="chipsets">
                    <Filters
                        label="What to chart"
                        id="hist-metric"
                        options=metrics
                        current=metric_word
                        pick=Callback::new(move |word: String| {
                            metric.set(match word.as_str() {
                                "latency" => Metric::Latency,
                                "devices" => Metric::Devices,
                                _ => Metric::Speed,
                            })
                        })
                    />
                    <Filters
                        label="Time span"
                        id="hist-range"
                        options=ranges
                        current=range_word
                        pick=Callback::new(move |word: String| {
                            store.hist_range.set(match word.as_str() {
                                "day" => Range::Day,
                                "week" => Range::Week,
                                _ => Range::Hour,
                            });
                            store.refresh_history(true);
                        })
                    />
                </div>
            </div>
            <HistoryChart metric=metric />
        </section>
    }
}

/// How much of the data budget is used, and how to make the rest last.
#[component]
fn BudgetWidget() -> impl IntoView {
    let store = store();
    let on = Memo::new(move |_| store.snap.with(|s| s.budget.is_some()));
    let status = budget::status();
    let share = budget::used_share(status);
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="Data budget" id="budget-widget">
            <div class="panel-head">
                <h2>"Data budget"</h2>
                <a class="more" href="#settings/budget">{move || if on.get() { "Budget settings" } else { "Set one" }}</a>
            </div>
            <Show
                when=move || on.get()
                fallback=|| view! { <p class="empty">"No data budget is set. If your provider allows so much a month, Beacon can count it and warn you in time."</p> }
            >
                <p>
                    <b id="budget-used">
                        {move || status.with(|b| format!("{} of {} GB", fmt::gb(b.used), fmt::gb(b.allowance)))}
                    </b>
                    {move || format!(" · {}", budget::state_word(status.with(|b| b.state)))}
                </p>
                <div class="meter">
                    <div class="meter-fill" id="budget-widget-bar" style:transform=move || fmt::filled(share.get().max(0.0))></div>
                </div>
                <p class="note">
                    {move || {
                        status.with(|b| {
                            format!("Renews in {} · {} a day keeps it going", budget::days_until(b.renews), fmt::size(b.today_share))
                        })
                    }}
                </p>
            </Show>
        </section>
    }
}

#[component]
fn DnsShieldWidget() -> impl IntoView {
    let store = store();
    let ads = Signal::derive(move || store.draft.with(|c| c.dns.block_ads));
    let adult = Signal::derive(move || store.draft.with(|c| c.dns.block_adult));
    let upstream = move || {
        store.draft.with(|c| {
            if c.dns.upstream.is_empty() {
                "None".to_owned()
            } else {
                c.dns.upstream.join(", ")
            }
        })
    };
    let records_count = move || store.draft.with(|c| c.dns.records.len());
    let queries_s = Spring::follow(0.0, "default", move || store.snap.with(|s| s.dns.queries as f64));
    let blocked_s = Spring::follow(0.0, "default", move || store.snap.with(|s| s.dns.blocked as f64));
    let listed_s = Spring::follow(0.0, "default", move || store.snap.with(|s| s.dns.listed as f64));
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="DNS shield">
            <div class="panel-head">
                <h2>"DNS shield"</h2>
                <div class="actions">
                    <button
                        class="more"
                        type="button"
                        on:click=move |_| store.request(ClientMsg::UpdateLists)
                    >
                        "Update lists"
                    </button>
                    <a class="more" href="#settings/dns">"DNS settings"</a>
                </div>
            </div>
            <dl class="facts">
                <dt>"Lookups today"</dt>
                <dd>{move || format!("{} ({} blocked)", fmt::count(queries_s.get().max(0.0).round() as u64), fmt::count(blocked_s.get().max(0.0).round() as u64))}</dd>
                <dt>"Names on the lists"</dt>
                <dd>{move || fmt::count(listed_s.get().max(0.0).round() as u64)}</dd>
                <dt>"Looked up at"</dt>
                <dd class="mono">{upstream}</dd>
                <dt>"Local names"</dt>
                <dd>{move || records_count().to_string()}</dd>
            </dl>
            <div class="list">
                <div class="setrow">
                    <div class="setrow-text">
                        <b>"Block ads and trackers"</b>
                        <p>"For every device on the network."</p>
                    </div>
                    <Switch
                        label="Block ads and trackers"
                        on=ads
                        toggle=Callback::new(move |()| {
                            let next = !ads.get_untracked();
                            store.edit(|c| c.dns.block_ads = next);
                        })
                    />
                </div>
                <div class="setrow">
                    <div class="setrow-text">
                        <b>"Block adult sites"</b>
                        <p>"For every device on the network."</p>
                    </div>
                    <Switch
                        label="Block adult sites"
                        on=adult
                        toggle=Callback::new(move |()| {
                            let next = !adult.get_untracked();
                            store.edit(|c| c.dns.block_adult = next);
                        })
                    />
                </div>
            </div>
        </section>
    }
}

#[component]
fn DhcpPoolWidget() -> impl IntoView {
    let store = store();
    let stats = move || {
        let (addr, prefix, domain, start, end, hours, reserved, gw) = store.draft.with(|c| {
            (
                c.lan.address.clone(),
                c.lan.prefix,
                c.lan.domain.clone(),
                c.dhcp.start.clone(),
                c.dhcp.end.clone(),
                c.dhcp.lease_hours,
                c.devices.iter().filter(|d| !d.fixed_ip.is_empty()).count(),
                c.wan.gateway.clone(),
            )
        });
        let parse_last = |ip: &str| ip.rsplit('.').next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let pool_size = parse_last(&end).saturating_sub(parse_last(&start)).saturating_add(1).max(1);
        let active_leases = store.snap.with(|s| s.devices.iter().filter(|d| d.online && !d.ip.is_empty()).count()) as u32;
        let ratio = (active_leases as f64 / pool_size as f64).clamp(0.0, 1.0);
        (addr, prefix, domain, start, end, hours, reserved, gw, active_leases, pool_size, ratio)
    };
    let active_s = Spring::follow(0.0, "default", move || stats().8 as f64);
    let ratio_s = Spring::follow(0.0, "default", move || stats().10);
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="Addresses at home">
            <div class="panel-head">
                <h2>"Addresses at home"</h2>
                <a class="more" href="#settings/home">"Home network"</a>
            </div>
            <dl class="facts">
                <dt>"Router address"</dt>
                <dd class="mono">{move || format!("{}/{}", stats().0, stats().1)}</dd>
                <dt>"Provider's gateway"</dt>
                <dd class="mono">{move || if stats().7.is_empty() { "Direct".to_owned() } else { stats().7 }}</dd>
                <dt>"Handed out"</dt>
                <dd class="mono">{move || format!("{} to {}", stats().3, stats().4)}</dd>
                <dt>"Kept for"</dt>
                <dd>{move || fmt::duration(u64::from(stats().5) * 3600)}</dd>
                <dt>"In use"</dt>
                <dd>{move || format!("{:.0} of {} addresses, {} reserved", active_s.get().max(0.0), stats().9, stats().6)}</dd>
                <dt>"Local domain"</dt>
                <dd class="mono">{move || format!(".{}", stats().2)}</dd>
            </dl>
            <div class="meter">
                <div class="meter-fill" style:transform=move || fmt::filled(ratio_s.get().max(0.0))></div>
            </div>
        </section>
    }
}

#[component]
fn WifiApWidget() -> impl IntoView {
    let store = store();
    let infra = move || {
        let rules = store.draft.with(|c| c.devices.clone());
        store.snap.with(|s| {
            s.devices
                .iter()
                .filter(|d| {
                    let role = rules.iter().find(|r| r.mac == d.mac).map(|r| r.role).unwrap_or_default();
                    matches!(role, DeviceRole::Ap | DeviceRole::Modem) || d.ip == "10.10.10.1"
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let counts = move || {
        store.snap.with(|s| {
            let wifi = s.devices.iter().filter(|d| d.online && matches!(d.medium, Medium::Wifi2 | Medium::Wifi5)).count();
            let cable = s.devices.iter().filter(|d| d.online && d.medium == Medium::Cable).count();
            (wifi, cable)
        })
    };
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="Access points and Wi-Fi">
            <div class="panel-head">
                <h2>"Access points and Wi-Fi"</h2>
                <a class="more" href="#devices">"Devices"</a>
            </div>
            <p class="note">
                {move || {
                    let (w, c) = counts();
                    format!("{} on Wi-Fi and {c} on cable are online.", fmt::plural(w, "device"))
                }}
            </p>
            <div class="list">
                <For each=infra key=|d| d.mac.clone() let:d>
                    {
                        let role_tag = store.draft.with(|c| {
                            match c.rule_for(&d.mac).map(|r| r.role).unwrap_or_default() {
                                DeviceRole::Ap => "AP",
                                DeviceRole::Modem => "Modem",
                                _ => "Router",
                            }
                        });
                        view! {
                            <a class="item" href=format!("#device/{}", d.mac)>
                                <span class=if d.online { "dot" } else { "dot off" }></span>
                                <span class="grow">
                                    <b>{d.name.clone()}</b>
                                    <span class="sub">{format!("{} · {}", d.ip, d.mac)}</span>
                                </span>
                                <span class=if d.online { "tag on" } else { "tag" }>{role_tag}</span>
                            </a>
                        }
                    }
                </For>
            </div>
            <Show when=move || infra().is_empty()>
                <p class="empty">"Mark a device as an access point on its page to see it here."</p>
            </Show>
        </section>
    }
}

#[component]
fn FirewallWidget() -> impl IntoView {
    let store = store();
    let summary = move || {
        let (forwards, custom_rules, blocked_devs, bedtime_devs) = store.draft.with(|c| {
            (
                c.firewall.forwards.iter().filter(|f| f.enabled).count(),
                c.firewall.rules.iter().filter(|r| r.enabled).count(),
                c.devices.iter().filter(|d| d.blocked).count(),
                c.devices.iter().filter(|d| d.bedtime).count(),
            )
        });
        let (dropped, conns) = store.snap.with(|s| (s.firewall.dropped, s.firewall.connections));
        (forwards, custom_rules, blocked_devs, bedtime_devs, dropped, conns)
    };
    let conns_s = Spring::follow(0.0, "default", move || store.snap.with(|s| s.firewall.connections as f64));
    let dropped_s = Spring::follow(0.0, "default", move || store.snap.with(|s| s.firewall.dropped as f64));
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="Firewall and port forwards">
            <div class="panel-head">
                <h2>"Firewall and forwards"</h2>
                <a class="more" href="#firewall">"Firewall"</a>
            </div>
            <dl class="facts">
                <dt>"Active connections"</dt>
                <dd>{move || fmt::count(conns_s.get().max(0.0).round() as u64)}</dd>
                <dt>"Dropped from the internet"</dt>
                <dd>
                    {move || {
                        let packets = dropped_s.get().max(0.0).round() as u64;
                        format!("{} {} today", fmt::count(packets), if packets == 1 { "packet" } else { "packets" })
                    }}
                </dd>
                <dt>"Port forwards"</dt>
                <dd>{move || format!("{} active", summary().0)}</dd>
                <dt>"Custom rules"</dt>
                <dd>{move || format!("{} active", summary().1)}</dd>
                <dt>"Device restrictions"</dt>
                <dd>{move || format!("{} blocked · {} with bedtime", summary().2, summary().3)}</dd>
            </dl>
        </section>
    }
}

#[component]
fn LookupsWidget() -> impl IntoView {
    let store = store();
    Effect::new(move |_| store.request(ClientMsg::Lookups));
    let recent = move || {
        store.lookups.with(|list| list.iter().take(5).cloned().collect::<Vec<_>>())
    };
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="Latest lookups">
            <div class="panel-head">
                <h2>"Latest lookups"</h2>
                <button class="more" type="button" on:click=move |_| store.request(ClientMsg::Lookups)>
                    "Refresh"
                </button>
            </div>
            <div class="list">
                <For each=recent key=|l| (l.time, l.name.clone(), l.client.clone()) let:item>
                    <div class="item">
                        <span class="grow">
                            <b class="mono">{item.name.clone()}</b>
                            <span class="sub">{format!("asked by {} · {}", item.client, fmt::clock(item.time))}</span>
                        </span>
                        <span class=if item.blocked { "tag bad verdict" } else { "tag verdict" }>
                            {if item.blocked { "Blocked" } else { "Allowed" }}
                        </span>
                    </div>
                </For>
                <Show when=move || recent().is_empty()>
                    <p class="empty">"No lookups yet."</p>
                </Show>
            </div>
        </section>
    }
}

#[component]
fn VpnWidget() -> impl IntoView {
    let store = store();
    let vpn_info = move || {
        store.draft.with(|c| (c.vpn.enabled, c.vpn.port, c.vpn.address.clone(), c.vpn.peers.len()))
    };
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="VPN">
            <div class="panel-head">
                <h2>"VPN"</h2>
                <a class="more" href="#settings/vpn">"Configure VPN"</a>
            </div>
            <dl class="facts">
                <dt>"Status"</dt>
                <dd>{move || if vpn_info().0 { "Enabled" } else { "Off" }}</dd>
                <dt>"Port"</dt>
                <dd class="mono">{move || vpn_info().1.to_string()}</dd>
                <dt>"Router's address in it"</dt>
                <dd class="mono">{move || vpn_info().2}</dd>
                <dt>"Devices"</dt>
                <dd>{move || vpn_info().3}</dd>
            </dl>
        </section>
    }
}

#[component]
fn QuickActionsWidget() -> impl IntoView {
    let store = store();
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="Quick actions">
            <div class="panel-head">
                <h2>"Quick actions"</h2>
                <a class="more" href="#settings/system">"System"</a>
            </div>
            <p class="note">"Check the connection, or see the files Beacon writes."</p>
            <div class="actions">
                <button
                    class="more"
                    type="button"
                    on:click=move |_| store.request(ClientMsg::Diagnose { probe: Probe::Ping, target: "1.1.1.1".into() })
                >
                    "Ping 1.1.1.1"
                </button>
                <button
                    class="more"
                    type="button"
                    on:click=move |_| store.request(ClientMsg::ShowFile { kind: FileKind::Nftables, draft: false })
                >
                    "nftables.conf"
                </button>
                <button
                    class="more"
                    type="button"
                    on:click=move |_| store.request(ClientMsg::ShowFile { kind: FileKind::Dnsmasq, draft: false })
                >
                    "dnsmasq.conf"
                </button>
                <button
                    class="more"
                    type="button"
                    on:click=move |_| store.request(ClientMsg::ShowFile { kind: FileKind::Networkd, draft: false })
                >
                    "networkd units"
                </button>
                <button
                    class="more"
                    type="button"
                    on:click=move |_| store.request(ClientMsg::ShowFile { kind: FileKind::Export, draft: false })
                >
                    "Export JSON"
                </button>
            </div>
        </section>
    }
}
