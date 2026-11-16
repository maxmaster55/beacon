//! The overview: the story, the mascot's card, live figures, who is using
//! the most, the connections and the history chart.

use std::collections::{HashMap, HashSet, VecDeque};

use beacon_proto::net::{ClientMsg, DeviceRole, FileKind, Medium, Probe, Role, LAN_BRIDGE};
use beacon_proto::{Level, Range};
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use weaver_layout::{AnimatedLayout, DragReorder, Rect};

use crate::fmt;
use crate::mascot::{self, LiveMascot};
use crate::motion::{self, Spring};
use crate::pages::devices::{icon_for, medium_word};
use crate::store::store;
use crate::ui::chart::{HistoryChart, Metric};
use crate::ui::controls::Switch;
use crate::ui::events::EventList;
use crate::ui::{Blob, Filters, Icon, Stat};

const EQ_BARS: usize = 14;
const TALKERS: usize = 5;
const TALKER_LINGER_MS: f64 = 15_000.0;
const WIDGETS_KEY: &str = "beacon-widgets";

const ALL_WIDGETS: &[(&str, &str)] = &[
    ("figures", "Key figures"),
    ("talkers", "Top bandwidth"),
    ("links", "Connections"),
    ("dns_shield", "DNS shield"),
    ("dhcp_pool", "DHCP pool"),
    ("wifi_ap", "APs & Wi-Fi"),
    ("firewall", "Firewall & forwards"),
    ("lookups", "Live DNS lookups"),
    ("history", "History chart"),
    ("quick_actions", "Quick actions"),
    ("vpn", "VPN peers"),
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
    "activity",
];

fn load_widgets() -> Vec<String> {
    window()
        .local_storage()
        .ok()
        .flatten()
        .and_then(|s| s.get_item(WIDGETS_KEY).ok().flatten())
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .filter(|list| !list.is_empty())
        .unwrap_or_else(|| DEFAULT_WIDGETS.iter().map(|s| (*s).to_owned()).collect())
}

fn save_widgets(list: &[String]) {
    if let Some(storage) = window().local_storage().ok().flatten() {
        if let Ok(json) = serde_json::to_string(list) {
            let _ = storage.set_item(WIDGETS_KEY, &json);
        }
    }
}

const TRANSLATE_EPSILON: f64 = 0.4;

fn measure_widgets(layout: &AnimatedLayout<String>) -> HashMap<String, Rect> {
    let mut map = HashMap::new();
    let Some(grid) = document().get_element_by_id("widgets-grid") else { return map };
    let children = grid.children();
    for i in 0..children.length() {
        let Some(el) = children.item(i) else { continue };
        let Some(id) = el.get_attribute("data-widget") else { continue };
        let r = el.get_bounding_client_rect();
        let raw = Rect::new(r.left(), r.top(), r.width(), r.height());
        map.insert(id.clone(), layout.strip_offset(&id, raw, TRANSLATE_EPSILON));
    }
    map
}

fn apply_transforms(layout: &AnimatedLayout<String>) {
    let Some(grid) = document().get_element_by_id("widgets-grid") else { return };
    let children = grid.children();
    for i in 0..children.length() {
        let Some(el) = children.item(i) else { continue };
        let Some(key) = el.get_attribute("data-widget") else { continue };
        let Ok(html_el) = el.dyn_into::<web_sys::HtmlElement>() else { continue };
        if let Some((dx, dy)) = layout.translation(&key, TRANSLATE_EPSILON) {
            let _ = html_el
                .style()
                .set_property("translate", &format!("{dx:.1}px {dy:.1}px"));
        } else {
            let _ = html_el.style().remove_property("translate");
        }
    }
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
    let anim = StoredValue::new(AnimatedLayout::<String>::expressive());
    let reorder = StoredValue::new(DragReorder::<String>::new());
    let ticker = StoredValue::new(None::<u32>);
    on_cleanup(move || {
        if let Some(id) = ticker.get_value() {
            motion::remove_ticker(id);
        }
    });

    let run_flip = move |before: HashMap<String, Rect>| {
        wasm_bindgen_futures::spawn_local(async move {
            let after = anim.with_value(measure_widgets);
            if after.is_empty() {
                return;
            }
            anim.update_value(|layout| {
                layout.set_reduced_motion(motion::reduced_motion());
                layout.transition(&before, after);
                apply_transforms(layout);
            });
            if ticker.get_value().is_none() {
                let id = motion::add_ticker(move |dt| {
                    let mut moving = false;
                    anim.update_value(|layout| {
                        moving = layout.advance(dt);
                        apply_transforms(layout);
                    });
                    if !moving {
                        ticker.set_value(None);
                    }
                    moving
                });
                ticker.set_value(Some(id));
            }
        });
    };

    let has = move |id: &'static str| active.with(|list| list.iter().any(|w| w == id));
    let toggle = move |id: &'static str| {
        let before = anim.with_value(measure_widgets);
        active.update(|list| {
            if let Some(pos) = list.iter().position(|w| w == id) {
                list.remove(pos);
            } else {
                list.push(id.to_owned());
            }
            save_widgets(list);
        });
        run_flip(before);
    };
    let dragging = RwSignal::new(None::<String>);
    let shift = move |id: String, dir: isize| {
        let before = anim.with_value(measure_widgets);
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
        run_flip(before);
    };

    view! {
        <div class="page" data-page="overview">
            <div class="row">
                <Hero customizing=customizing active_count=Signal::derive(move || active.with(Vec::len)) />
                <SpeedCard />
            </div>
            <Alerts />
            <Show when=move || customizing.get()>
                <section class="panel enter" aria-label="Customize widgets">
                    <div class="panel-head">
                        <h2>"Customize home widgets"</h2>
                        <div class="actions">
                            <button
                                class="more"
                                type="button"
                                on:click=move |_| {
                                    let before = anim.with_value(measure_widgets);
                                    let all: Vec<String> = ALL_WIDGETS.iter().map(|(k, _)| (*k).to_owned()).collect();
                                    save_widgets(&all);
                                    active.set(all);
                                    run_flip(before);
                                }
                            >
                                "Show all"
                            </button>
                            <button
                                class="more"
                                type="button"
                                on:click=move |_| {
                                    let before = anim.with_value(measure_widgets);
                                    let def: Vec<String> = DEFAULT_WIDGETS.iter().map(|k| (*k).to_owned()).collect();
                                    save_widgets(&def);
                                    active.set(def);
                                    run_flip(before);
                                }
                            >
                                "Reset default"
                            </button>
                            <button class="primary small" type="button" on:click=move |_| customizing.set(false)>
                                "Done"
                            </button>
                        </div>
                    </div>
                    <p class="note">"Drag any widget card directly to rearrange it, or toggle widgets below. Layout transitions use weaver-layout springs."</p>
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
            <div class="row" id="widgets-grid">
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
                                draggable="true"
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
                                    let before = anim.with_value(measure_widgets);
                                    let px = f64::from(ev.client_x());
                                    let py = f64::from(ev.client_y());
                                    let mut changed = false;
                                    active.update(|list| {
                                        reorder.update_value(|r| {
                                            if r.reorder(list, &id_over, &before, px, py, now) {
                                                save_widgets(list);
                                                changed = true;
                                            }
                                        });
                                    });
                                    if changed {
                                        run_flip(before);
                                    }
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
                                                class="more danger"
                                                type="button"
                                                on:click={
                                                    let id_hide = id_hide.clone();
                                                    move |_| {
                                                        let before = anim.with_value(measure_widgets);
                                                        active.update(|list| {
                                                            list.retain(|w| *w != id_hide);
                                                            save_widgets(list);
                                                        });
                                                        run_flip(before);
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
    if !store.online.get() {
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
    let confirming = store.staged.with(|s| s.confirm.is_some());
    store.snap.with(|snap| {
        let internet = &snap.internet;
        let online = snap.devices.iter().filter(|d| d.online).count();
        let fresh = snap.devices.iter().filter(|d| d.is_new).count();
        if snap.alerts.iter().any(|a| a.key == "setup") {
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
        } else {
            let headline = match online {
                0 => "Online. Nobody is home.".to_owned(),
                1 => "Online. One device is home.".to_owned(),
                n => format!("Online. {n} devices are home."),
            };
            let mut status = match internet.latency_ms {
                Some(ms) => format!("The internet answers in {ms:.0} ms."),
                None => "The internet is connected.".to_owned(),
            };
            status.push_str(match fresh {
                0 => " Nothing needs you.",
                1 => " One device you have not seen before has joined.",
                _ => " Some devices you have not seen before have joined.",
            });
            (headline, status)
        }
    })
}

#[component]
fn Hero(customizing: RwSignal<bool>, active_count: Signal<usize>) -> impl IntoView {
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
                        on:click=move |_| customizing.update(|v| *v = !*v)
                    >
                        {move || format!("Widgets ({}/{})", active_count.get(), ALL_WIDGETS.len())}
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
    const GB: f64 = 1_073_741_824.0;
    let used = Memo::new(move |_| {
        let used = snap.with(|s| s.internet.today_down + s.internet.today_up) as f64;
        if used >= GB {
            (used / GB, "GB")
        } else {
            (used / 1_048_576.0, "MB")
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
    let setup = move || snap.with(|s| s.alerts.iter().any(|a| a.key == "setup"));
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
                    <small id="block-of">{move || format!("% of {} lookups", snap.with(|s| s.dns.queries))}</small>
                </div>
                <div class="meter">
                    <div class="meter-fill" id="block-bar" style:transform=move || format!("scaleX({:.4})", bar.get().clamp(0.0, 1.0))></div>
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
                            format!("{} down, {} up", fmt::size(s.internet.today_down), fmt::size(s.internet.today_up))
                        })
                    }}
                </div>
            </Stat>
        </section>
    }
}

/// What needs the person, worst first.
#[component]
fn Alerts() -> impl IntoView {
    let store = store();
    let expanded = RwSignal::new(false);
    let keys = move || store.snap.with(|s| s.alerts.iter().map(|a| a.key.clone()).collect::<Vec<_>>());
    let summary = move || {
        store.snap.with(|s| {
            let total = s.alerts.len();
            let new_count = s.alerts.iter().filter(|a| a.key.starts_with("new:")).count();
            let has_critical = s.alerts.iter().any(|a| a.level == Level::Critical);
            let worst = s.alerts.first().map(|a| a.text.clone()).unwrap_or_default();
            (total, new_count, has_critical, worst)
        })
    };
    let mark_all_fine = move |_| {
        let macs: Vec<String> = store.snap.with(|s| {
            s.alerts
                .iter()
                .filter_map(|a| a.key.strip_prefix("new:").map(str::to_owned))
                .collect()
        });
        for mac in macs {
            store.request(ClientMsg::SeenDevice { mac });
        }
        expanded.set(false);
    };
    view! {
        <section class="alerts" id="alerts" aria-label="Needs you" hidden=move || keys().is_empty()>
            <Show
                when=move || { keys().len() > 1 }
                fallback=move || {
                    view! {
                        <div class="alert-list">
                            <For each=keys key=|key| key.clone() let:key>
                                <Alert key=key />
                            </For>
                        </div>
                    }
                }
            >
                {move || {
                    let (total, new_count, has_critical, _) = summary();
                    let pill_class = if has_critical { "alert-pill critical" } else { "alert-pill" };
                    let label = if new_count == total {
                        format!("{total} new devices joined")
                    } else if new_count > 0 {
                        format!("{total} alerts · {new_count} new devices")
                    } else {
                        format!("{total} alerts need attention")
                    };
                    view! {
                        <div class=pill_class>
                            <Icon name=Signal::derive(|| "bell") />
                            <span class="grow">{label}</span>
                            <span class="actions">
                                <button
                                    class="more"
                                    type="button"
                                    on:click=move |_| expanded.update(|v| *v = !*v)
                                >
                                    {move || if expanded.get() { "Hide" } else { "Show all" }}
                                </button>
                                <Show when=move || { summary().1 > 0 }>
                                    <button class="more" type="button" on:click=mark_all_fine>
                                        "Mark all fine"
                                    </button>
                                </Show>
                            </span>
                        </div>
                        <Show when=move || expanded.get()>
                            <div class="alert-list">
                                <For each=keys key=|key| key.clone() let:key>
                                    <Alert key=key />
                                </For>
                            </div>
                        </Show>
                    }
                }}
            </Show>
        </section>
    }
}

#[component]
fn Alert(key: String) -> impl IntoView {
    let store = store();
    let alert = Memo::new({
        let key = key.clone();
        move |_| store.snap.with(|s| s.alerts.iter().find(|a| a.key == key).cloned())
    });
    let level = move || alert.with(|a| a.as_ref().map_or(Level::Info, |a| a.level));
    let class = move || match level() {
        Level::Critical => "alert critical",
        Level::Warn => "alert",
        Level::Info => "alert info",
    };
    let icon = Signal::derive(move || if level() == Level::Info { "circle-help" } else { "triangle-alert" });
    let actions = if let Some(mac) = key.strip_prefix("new:") {
        let mac = mac.to_owned();
        let (block_mac, seen_mac) = (mac.clone(), mac.clone());
        view! {
            <span class="actions">
                <a class="more" href=format!("#device/{mac}")>"Look at it"</a>
                <button
                    class="more"
                    type="button"
                    data-act="block"
                    on:click=move |_| {
                        let name = store.device(&block_mac).map(|d| d.name).unwrap_or_default();
                        store.edit(|draft| draft.rule_mut(&block_mac).blocked = true);
                        store.request(ClientMsg::SeenDevice { mac: block_mac.clone() });
                        store.say(&format!("{name} will be blocked once you apply."));
                    }
                >
                    "Block"
                </button>
                <button class="more" type="button" data-act="seen" on:click=move |_| store.request(ClientMsg::SeenDevice { mac: seen_mac.clone() })>
                    "It is fine"
                </button>
            </span>
        }
            .into_any()
    } else if key == "setup" {
        view! { <span class="actions"><a class="more" href="#settings/internet">"Open Settings"</a></span> }.into_any()
    } else {
        ().into_any()
    };
    view! {
        <div class=class>
            <Icon name=icon />
            <span class="grow">{move || alert.with(|a| a.as_ref().map(|a| a.text.clone()).unwrap_or_default())}</span>
            {actions}
        </div>
    }
}

/// Who is using the most right now.
#[component]
fn Talkers() -> impl IntoView {
    let store = store();
    let seen_at = StoredValue::new(HashMap::<String, f64>::new());
    let appeared = StoredValue::new(HashSet::<String>::new());
    let last_next = StoredValue::new(Vec::<String>::new());
    let leaving = RwSignal::new(HashMap::<String, f64>::new());
    let busiest = RwSignal::new(Vec::<String>::new());

    Effect::new(move |_| {
        let now = js_sys::Date::now();
        let (next, online_set) = store.snap.with(|s| {
            let online_set: HashSet<String> = s
                .devices
                .iter()
                .filter(|d| d.online)
                .map(|d| d.mac.clone())
                .collect();
            let mut active_candidates: Vec<(String, f64, f64)> = Vec::new();
            seen_at.update_value(|map| {
                map.retain(|mac, ts| online_set.contains(mac) && now - *ts < TALKER_LINGER_MS);
                for d in &s.devices {
                    let rate = d.down + d.up;
                    if d.online && rate > 1000.0 {
                        map.insert(d.mac.clone(), now);
                    }
                    if d.online {
                        if let Some(&ts) = map.get(&d.mac) {
                            if rate > 1000.0 || now - ts < TALKER_LINGER_MS {
                                active_candidates.push((d.mac.clone(), rate, ts));
                            }
                        }
                    }
                }
            });
            active_candidates.sort_by(|a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| b.2.total_cmp(&a.2))
                    .then_with(|| a.0.cmp(&b.0))
            });
            let next = active_candidates
                .into_iter()
                .take(TALKERS)
                .map(|(mac, ..)| mac)
                .collect::<Vec<_>>();
            (next, online_set)
        });

        appeared.update_value(|a| a.retain(|mac| online_set.contains(mac)));
        last_next.set_value(next.clone());

        let prev = busiest.get_untracked();
        let mut combined = next.clone();
        let mut newly_leaving = Vec::new();
        leaving.update(|l| {
            l.retain(|mac, ts| {
                if next.contains(mac) || online_set.contains(mac) {
                    false
                } else if now - *ts < 240.0 {
                    combined.push(mac.clone());
                    true
                } else {
                    false
                }
            });
            for mac in &prev {
                // Only animate hiding when the device disappears for good (goes offline),
                // not when it is merely idle or bumped out of the top list while still online.
                if !next.contains(mac) && !online_set.contains(mac) && !l.contains_key(mac) {
                    l.insert(mac.clone(), now);
                    combined.push(mac.clone());
                    newly_leaving.push(mac.clone());
                }
            }
        });
        if !newly_leaving.is_empty() {
            set_timeout(
                move || {
                    let now = js_sys::Date::now();
                    let mut remove = false;
                    leaving.update(|l| {
                        let before = l.len();
                        l.retain(|_, ts| now - *ts < 220.0);
                        remove = l.len() != before;
                    });
                    if remove {
                        busiest.update(|b| {
                            let l = leaving.get_untracked();
                            last_next.with_value(|n| b.retain(|mac| n.contains(mac) || l.contains_key(mac)));
                        });
                    }
                },
                std::time::Duration::from_millis(240),
            );
        }
        if busiest.get_untracked() != combined {
            busiest.set(combined);
        }
    });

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
                        let mac_idx = mac.clone();
                        let index = Signal::derive(move || {
                            busiest.with(|b| b.iter().position(|m| *m == mac_idx).unwrap_or(0))
                        });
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
                        let is_leaving = move || leaving.with(|l| l.contains_key(&mac_leave));
                        let first_appear = appeared.with_value(|a| !a.contains(&mac));
                        if first_appear {
                            appeared.update_value(|a| {
                                a.insert(mac.clone());
                            });
                        }
                        view! {
                            <a class="item" class:no-enter=move || !first_appear class:leaving=is_leaving href=format!("#device/{mac}")>
                                <Blob index=index lively=true icon=icon />
                                <span class="grow">
                                    <b>{read(|d| d.name.clone())}</b>
                                    <span class="sub">{read(|d| format!("{} · {}", d.ip, medium_word(d)))}</span>
                                </span>
                                <span class="bar" aria-hidden="true">
                                    <i style:transform=move || format!("scaleX({:.3})", bar_spring.get().clamp(0.02, 1.0))></i>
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
        store.snap.with(|s| s.links.iter().filter(|l| l.role != Role::Other).map(|l| l.name.clone()).collect::<Vec<_>>())
    };
    view! {
        <section class="panel grow2 enter" style="--i:5" aria-label="Connections">
            <h2>"Connections"</h2>
            <div class="list" id="links">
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
                                (title, tag, detail, link.up, link.up && link.role == Role::Internet)
                            })
                        };
                        view! {
                            <div class="item">
                                <span class=move || if words().3 { "dot" } else { "dot off" }></span>
                                <span class="grow">
                                    <b>{move || words().0}</b>
                                    <span class="sub">{move || words().2}</span>
                                </span>
                                <span class=move || if words().4 { "tag on" } else { "tag" }>{move || words().1}</span>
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
                <dd>{move || format!("{:.0} ({:.0} blocked)", queries_s.get().max(0.0), blocked_s.get().max(0.0))}</dd>
                <dt>"Blocklist domains"</dt>
                <dd>{move || format!("{:.0}", listed_s.get().max(0.0))}</dd>
                <dt>"Upstream resolvers"</dt>
                <dd class="mono">{upstream}</dd>
                <dt>"Local DNS records"</dt>
                <dd>{move || format!("{} configured", records_count())}</dd>
            </dl>
            <div class="list">
                <div class="setrow">
                    <div class="setrow-text">
                        <b>"Block ads and trackers"</b>
                        <p>"Stops known ad and telemetry domains across all home devices."</p>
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
                        <p>"Filters adult domains network-wide."</p>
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
        <section class="panel grow2 enter" style="--i:5" aria-label="DHCP pool">
            <div class="panel-head">
                <h2>"DHCP & subnet"</h2>
                <a class="more" href="#settings/lan">"Home network"</a>
            </div>
            <dl class="facts">
                <dt>"Router address"</dt>
                <dd class="mono">{move || format!("{}/{}", stats().0, stats().1)}</dd>
                <dt>"Upstream gateway"</dt>
                <dd class="mono">{move || if stats().7.is_empty() { "Direct".to_owned() } else { stats().7 }}</dd>
                <dt>"DHCP range"</dt>
                <dd class="mono">{move || format!("{} – {} ({}h lease)", stats().3, stats().4, stats().5)}</dd>
                <dt>"Pool usage"</dt>
                <dd>{move || format!("{:.0} active of {} addresses ({} reserved)", active_s.get().max(0.0), stats().9, stats().6)}</dd>
                <dt>"Local domain"</dt>
                <dd class="mono">{move || format!(".{}", stats().2)}</dd>
            </dl>
            <div class="meter">
                <div class="meter-fill" style:transform=move || format!("scaleX({:.3})", ratio_s.get().clamp(0.0, 1.0))></div>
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
                <h2>"Access points & Wi-Fi"</h2>
                <a class="more" href="#devices">"Devices"</a>
            </div>
            <p class="note">
                {move || {
                    let (w, c) = counts();
                    format!("{w} wireless clients and {c} wired infrastructure nodes online.")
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
                <h2>"Firewall & forwards"</h2>
                <a class="more" href="#settings/firewall">"Firewall"</a>
            </div>
            <dl class="facts">
                <dt>"Active connections"</dt>
                <dd>{move || format!("{:.0}", conns_s.get().max(0.0))}</dd>
                <dt>"WAN packets dropped"</dt>
                <dd>{move || format!("{:.0} since midnight", dropped_s.get().max(0.0))}</dd>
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
        <section class="panel grow2 enter" style="--i:5" aria-label="Live DNS lookups">
            <div class="panel-head">
                <h2>"Live DNS lookups"</h2>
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
                    <p class="empty">"No recent DNS queries recorded yet."</p>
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
        <section class="panel grow2 enter" style="--i:5" aria-label="WireGuard VPN">
            <div class="panel-head">
                <h2>"WireGuard VPN"</h2>
                <a class="more" href="#settings/vpn">"Configure VPN"</a>
            </div>
            <dl class="facts">
                <dt>"Status"</dt>
                <dd>{move || if vpn_info().0 { "Enabled" } else { "Off" }}</dd>
                <dt>"UDP port"</dt>
                <dd class="mono">{move || vpn_info().1.to_string()}</dd>
                <dt>"VPN subnet"</dt>
                <dd class="mono">{move || vpn_info().2}</dd>
                <dt>"Configured peers"</dt>
                <dd>{move || format!("{} peers", vpn_info().3)}</dd>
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
                <h2>"Quick actions & files"</h2>
                <a class="more" href="#settings/system">"System"</a>
            </div>
            <p class="note">"Inspect the live system configs Beacon generates or run quick diagnostics."</p>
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
