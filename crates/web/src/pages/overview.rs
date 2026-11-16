//! The overview: the story, the mascot's card, live figures, who is using
//! the most, the connections and the history chart.

use std::collections::VecDeque;

use beacon_proto::net::{ClientMsg, Medium, Role, LAN_BRIDGE};
use beacon_proto::{Level, Range};
use leptos::prelude::*;

use crate::fmt;
use crate::mascot::{self, LiveMascot};
use crate::motion::Spring;
use crate::pages::devices::{icon_for, medium_word};
use crate::store::store;
use crate::ui::chart::{HistoryChart, Metric};
use crate::ui::events::EventList;
use crate::ui::{Blob, Filters, Icon, Stat};

const EQ_BARS: usize = 14;
const TALKERS: usize = 5;

#[component]
pub fn Overview() -> impl IntoView {
    view! {
        <div class="page" data-page="overview">
            <div class="row">
                <Hero />
                <SpeedCard />
            </div>
            <Alerts />
            <Figures />
            <div class="row">
                <Talkers />
                <Links />
            </div>
            <History />
            <section class="panel enter" style="--i:7" aria-label="Recent activity">
                <div class="panel-head">
                    <h2>"Recent activity"</h2>
                    <a class="more" href="#activity">"See all"</a>
                </div>
                <EventList id="events-recent" limit=4 empty_id="events-recent-empty" />
            </section>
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
fn Hero() -> impl IntoView {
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
    let going_up = move || format!("{} going up", store.snap.with(|s| fmt::rate(s.internet.up_rate)));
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
    let busiest = Memo::new(move |_| {
        store.snap.with(|s| {
            let mut busy: Vec<_> = s.devices.iter().filter(|d| d.online && d.down + d.up > 1000.0).collect();
            busy.sort_by(|a, b| (b.down + b.up).total_cmp(&(a.down + a.up)));
            busy.iter().take(TALKERS).map(|d| d.mac.clone()).collect::<Vec<_>>()
        })
    });
    let top = Memo::new(move |_| {
        let first = busiest.with(|b| b.first().cloned());
        first
            .and_then(|mac| store.snap.with(|s| s.devices.iter().find(|d| d.mac == mac).map(|d| d.down + d.up)))
            .unwrap_or(1.0)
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
                        let index = Signal::derive({
                            let mac = mac.clone();
                            move || busiest.with(|b| b.iter().position(|m| *m == mac).unwrap_or(0))
                        });
                        let device = Memo::new({
                            let mac = mac.clone();
                            move |_| store.snap.with(|s| s.devices.iter().find(|d| d.mac == mac).cloned())
                        });
                        let read = move |f: fn(&beacon_proto::net::Device) -> String| {
                            move || device.with(|d| d.as_ref().map(f).unwrap_or_default())
                        };
                        let width = move || {
                            let used = device.with(|d| d.as_ref().map_or(0.0, |d| d.down + d.up));
                            (used / top.get()).clamp(0.02, 1.0)
                        };
                        let icon = Signal::derive(move || device.with(|d| icon_for(d.as_ref().map_or("", |d| &d.kind))));
                        view! {
                            <a class="item" href=format!("#device/{mac}")>
                                <Blob index=index lively=true icon=icon />
                                <span class="grow">
                                    <b>{read(|d| d.name.clone())}</b>
                                    <span class="sub">{read(|d| format!("{} · {}", d.ip, medium_word(d)))}</span>
                                </span>
                                <span class="bar" aria-hidden="true">
                                    <i style:transform=move || format!("scaleX({:.3})", width())></i>
                                </span>
                                <span class="rate">{read(|d| fmt::rate(d.down))}</span>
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
