//! One device's page: what it is using, and the rules the router applies
//! to it.

use beacon_proto::net::{ClientMsg, DeviceRule, Used};
use leptos::html;
use leptos::prelude::*;

use crate::fmt;
use crate::pages::devices::{ago, icon_for, medium_word, toggle_block};
use crate::pages::firewall::forward_sheet;
use crate::route::go;
use crate::store::store;
use crate::ui::sheet::read;
use crate::ui::{Icon, Panel, SetRow, Stat, Switch};

/// Use over some time, as its two directions.
fn both_ways(used: Used) -> String {
    format!("{} down, {} up", fmt::size(used.down), fmt::size(used.up))
}

#[component]
pub fn DevicePage(#[prop(into)] mac: Signal<String>) -> impl IntoView {
    let store = store();
    let device = Memo::new(move |_| {
        let mac = mac.get();
        store.snap.with(|s| s.devices.iter().find(|d| d.mac == mac).cloned())
    });
    // Forgotten, or a stale link: back to the list once the list is known.
    Effect::new(move |_| {
        let known = store.snap.with(|s| !s.devices.is_empty());
        if device.with(Option::is_none) && store.online.get() && known {
            go("devices");
        }
    });
    let rule = Memo::new(move |_| {
        let mac = mac.get();
        store.draft.with(|d| d.rule_for(&mac).cloned()).unwrap_or_else(|| DeviceRule::new(&mac))
    });
    let read_device = move |f: fn(&beacon_proto::net::Device) -> String| move || device.with(|d| d.as_ref().map(f).unwrap_or_default());
    // A rate or size, split into its number and unit for the stat cards.
    let split = move |f: fn(&beacon_proto::net::Device) -> String| {
        let text = read_device(f);
        (
            move || text().split_once(' ').map(|(n, _)| n.to_owned()).unwrap_or_default(),
            move || text().split_once(' ').map(|(_, u)| u.to_owned()).unwrap_or_default(),
        )
    };
    let (down, down_unit) = split(|d| fmt::rate(d.down));
    let (up, up_unit) = split(|d| fmt::rate(d.up));
    let (today, today_unit) = split(|d| fmt::size(d.today.total()));
    let (period, period_unit) = split(|d| fmt::size(d.period.total()));

    let rename = move |_| {
        let mac = mac.get_untracked();
        let shown = device.with_untracked(|d| d.as_ref().filter(|d| d.named).map(|d| d.name.clone()).unwrap_or_default());
        store.sheet.ask_text("Name this device", "Name", shown, "Save", move |name| {
            store.request(ClientMsg::RenameDevice { mac, name });
        });
    };

    view! {
        <div class="page" data-page="device">
            <a class="back" href="#devices"><Icon name="arrow-left" />"Devices"</a>
            <section class="app-hero enter" id="device-hero">
                <span class="blob"><Icon name=Signal::derive(move || device.with(|d| icon_for(d.as_ref().map_or("", |d| &d.kind)))) /></span>
                <div class="app-title">
                    <h1>{read_device(|d| d.name.clone())}</h1>
                    <p>
                        {read_device(|d| {
                            if d.online {
                                format!("Online · {}", medium_word(d))
                            } else {
                                format!("Away · last seen {}", ago(d.last_seen))
                            }
                        })}
                    </p>
                </div>
                <div class="app-main">
                    <button class="primary small" type="button" data-act="rename" on:click=rename>"Rename"</button>
                </div>
            </section>
            <section class="stats enter" style="--i:1" aria-label="Use">
                <Stat tone="s1" label="Down now">
                    <div class="stat-num"><span id="device-down">{down}</span><small id="device-down-unit">{down_unit}</small></div>
                </Stat>
                <Stat tone="s2" label="Up now">
                    <div class="stat-num"><span id="device-up">{up}</span><small id="device-up-unit">{up_unit}</small></div>
                </Stat>
                <Stat tone="s3" label="Today">
                    <div class="stat-num"><span id="device-today">{today}</span><small id="device-today-unit">{today_unit}</small></div>
                    <div class="stat-foot" id="device-today-foot">{read_device(|d| both_ways(d.today))}</div>
                </Stat>
                <Stat tone="s4" label="This period">
                    <div class="stat-num"><span id="device-period">{period}</span><small id="device-period-unit">{period_unit}</small></div>
                    <div class="stat-foot" id="device-period-foot">{read_device(|d| both_ways(d.period))}</div>
                </Stat>
            </section>
            <div class="row top">
                <Panel title="Rules for this device" class="grow3">
                    <Rules mac=mac rule=rule device=device />
                </Panel>
                <Panel title="Details" class="grow2">
                    <Facts device=device />
                    <Actions mac=mac device=device />
                </Panel>
            </div>
        </div>
    }
}

#[component]
fn Rules(
    #[prop(into)] mac: Signal<String>,
    rule: Memo<DeviceRule>,
    device: Memo<Option<beacon_proto::net::Device>>,
) -> impl IntoView {
    let store = store();
    let edit = move |change: fn(&mut DeviceRule)| {
        let mac = mac.get_untracked();
        store.edit(|draft| change(draft.rule_mut(&mac)));
    };
    let fixed = Memo::new(move |_| rule.with(|r| !r.fixed_ip.is_empty()));
    let ip = move || device.with(|d| d.as_ref().map(|d| d.ip.clone()).unwrap_or_default());
    let toggle_fixed = move |()| {
        let ip = ip();
        let mac = mac.get_untracked();
        if fixed.get_untracked() {
            // A limit is matched by address, so it goes too.
            store.edit(|draft| {
                let rule = draft.rule_mut(&mac);
                rule.fixed_ip.clear();
                rule.limit_mbit = 0;
            });
        } else if ip.is_empty() {
            store.say("It has no address to reserve yet.");
        } else {
            store.edit(|draft| draft.rule_mut(&mac).fixed_ip = ip);
        }
    };
    let set_time = move |from: bool, value: String| {
        let mac = mac.get_untracked();
        store.edit(|draft| {
            let rule = draft.rule_mut(&mac);
            if from {
                rule.bed_from = value;
            } else {
                rule.bed_to = value;
            }
        });
    };
    let limit = move |_| {
        let current = rule.get_untracked();
        if current.fixed_ip.is_empty() {
            store.say("Switch on \"Always the same address\" first: the limit follows the address.");
            return;
        }
        let name = device.with_untracked(|d| d.as_ref().map(|d| d.name.clone()).unwrap_or_default());
        let value = if current.limit_mbit == 0 { String::new() } else { current.limit_mbit.to_string() };
        let input = NodeRef::<html::Input>::new();
        let mac = mac.get_untracked();
        store.sheet.ask(
            format!("Speed limit for {name}"),
            "Set",
            false,
            move || {
                view! {
                    <label class="field">
                        <span class="field-label">"Megabits per second, each way"</span>
                        <input node_ref=input id="sheet-input" type="text" inputmode="numeric" value=value.clone() placeholder="No limit" autocomplete="off" />
                    </label>
                    <p>"Leave it empty for no limit."</p>
                }
            },
            move || {
                let text = read(input);
                match (text.is_empty(), text.parse::<u32>()) {
                    (true, _) => store.edit(|d| d.rule_mut(&mac).limit_mbit = 0),
                    (false, Ok(limit)) => store.edit(|d| d.rule_mut(&mac).limit_mbit = limit),
                    (false, Err(_)) => store.say("Enter a whole number of megabits, or nothing."),
                }
            },
        );
    };

    view! {
        <div id="device-rules">
            <SetRow title="Internet access" about="Off cuts it from the internet, not from the house.">
                <Switch
                    label="Internet access"
                    on=Signal::derive(move || !rule.with(|r| r.blocked))
                    toggle=Callback::new(move |()| toggle_block(&mac.get_untracked()))
                    attr:data-act="toggle-block"
                />
            </SetRow>
            <SetRow
                title="Always the same address"
                about=move || {
                    let r = rule.get();
                    if !r.fixed_ip.is_empty() {
                        format!("{} is reserved for it.", r.fixed_ip)
                    } else if ip().is_empty() {
                        "It has no address yet.".to_owned()
                    } else {
                        format!("It has {} for now; the router may hand it another.", ip())
                    }
                }
            >
                <Switch
                    label="Always the same address"
                    on=fixed
                    toggle=Callback::new(toggle_fixed)
                    attr:data-act="toggle-fixed"
                />
            </SetRow>
            <SetRow title="Bedtime" about="No internet between these times, every day.">
                <span class="times">
                    <input
                        type="time"
                        aria-label="Bedtime starts"
                        prop:value=move || rule.with(|r| r.bed_from.clone())
                        on:change=move |ev| set_time(true, event_target_value(&ev))
                    />
                    "to"
                    <input
                        type="time"
                        aria-label="Bedtime ends"
                        prop:value=move || rule.with(|r| r.bed_to.clone())
                        on:change=move |ev| set_time(false, event_target_value(&ev))
                    />
                </span>
                <Switch
                        label="Bedtime"
                        on=Signal::derive(move || rule.with(|r| r.bedtime))
                        toggle=Callback::new(move |()| edit(|r| r.bedtime = !r.bedtime))
                        attr:data-act="toggle-bedtime"
                    />
            </SetRow>
            <SetRow
                title="Speed limit"
                about=move || match (rule.with(|r| r.limit_mbit), fixed.get()) {
                    (0, true) => "Unlimited.".to_owned(),
                    (0, false) => "Unlimited. A limit needs the address reserved first.".to_owned(),
                    (limit, _) => format!("At most {limit} Mb/s in each direction."),
                }
            >
                <button class="more" type="button" data-act="limit" on:click=limit>"Set"</button>
            </SetRow>
            <SetRow
                title="Device type"
                about="How it connects or what it is (used when Wi-Fi runs on an external AP or modem)."
            >
                <crate::ui::controls::Filters
                    label="Device type"
                    options=Signal::derive(|| {
                        crate::ui::controls::pairs(&[
                            ("auto", "Auto"),
                            ("wireless", "Wi-Fi"),
                            ("wired", "Cable"),
                            ("ap", "AP"),
                            ("modem", "Modem"),
                        ])
                    })
                    current=Signal::derive(move || {
                        match rule.with(|r| r.role) {
                            beacon_proto::net::DeviceRole::Auto => "auto",
                            beacon_proto::net::DeviceRole::Wired => "wired",
                            beacon_proto::net::DeviceRole::Wireless => "wireless",
                            beacon_proto::net::DeviceRole::Ap => "ap",
                            beacon_proto::net::DeviceRole::Modem => "modem",
                        }
                        .to_owned()
                    })
                    pick=Callback::new(move |val: String| {
                        let mac = mac.get_untracked();
                        let role = match val.as_str() {
                            "wired" => beacon_proto::net::DeviceRole::Wired,
                            "wireless" => beacon_proto::net::DeviceRole::Wireless,
                            "ap" => beacon_proto::net::DeviceRole::Ap,
                            "modem" => beacon_proto::net::DeviceRole::Modem,
                            _ => beacon_proto::net::DeviceRole::Auto,
                        };
                        store.edit(|draft| draft.rule_mut(&mac).role = role);
                    })
                />
            </SetRow>
        </div>
    }
}

#[component]
fn Facts(device: Memo<Option<beacon_proto::net::Device>>) -> impl IntoView {
    let store = store();
    let facts = move || {
        let Some(d) = device.get() else { return Vec::new() };
        let forwards: Vec<String> = store.draft.with(|draft| {
            draft
                .firewall
                .forwards
                .iter()
                .filter(|f| f.to == d.ip && !d.ip.is_empty())
                .map(|f| format!("{} ({})", f.port, f.name))
                .collect()
        });
        let signal = d.signal_dbm.map(|dbm| format!(", signal {dbm} dBm")).unwrap_or_default();
        vec![
            ("Address", d.ip.clone(), false),
            ("Hardware address", d.mac.clone(), true),
            ("Maker", d.vendor.clone(), false),
            ("Connection", format!("{}{signal}", medium_word(&d)), false),
            ("Calls itself", d.hostname.clone(), true),
            ("First seen", fmt::day_time(d.first_seen), false),
            ("Forwarded ports", if forwards.is_empty() { "None".into() } else { forwards.join(", ") }, false),
        ]
        .into_iter()
        .filter(|(_, value, _)| !value.is_empty())
        .collect::<Vec<_>>()
    };
    view! {
        <dl class="facts" id="device-facts">
            {move || {
                facts()
                    .into_iter()
                    .map(|(name, value, mono)| view! { <dt>{name}</dt><dd class:mono=mono>{value}</dd> })
                    .collect_view()
            }}
        </dl>
    }
}

#[component]
fn Actions(#[prop(into)] mac: Signal<String>, device: Memo<Option<beacon_proto::net::Device>>) -> impl IntoView {
    let store = store();
    let forget = move |_| {
        let mac = mac.get_untracked();
        let name = device.with_untracked(|d| d.as_ref().map(|d| d.name.clone()).unwrap_or_default());
        store.sheet.ask(
            "Forget this device?",
            "Forget",
            true,
            move || {
                view! {
                    <p>
                        {name.clone()}
                        " is removed from the list. Its rules stay until you change them, and it shows up as new if it comes back."
                    </p>
                }
            },
            move || {
                store.request(ClientMsg::ForgetDevice { mac });
                go("devices");
            },
        );
    };
    view! {
        <div class="actions" id="device-actions">
            <button class="more" type="button" data-act="wake" on:click=move |_| store.request(ClientMsg::Wake { mac: mac.get_untracked() })>
                "Wake it up"
            </button>
            <button
                class="more"
                type="button"
                data-act="add-forward"
                on:click=move |_| {
                    let ip = device.with_untracked(|d| d.as_ref().map(|d| d.ip.clone()).unwrap_or_default());
                    forward_sheet(None, ip);
                }
            >
                "Forward a port"
            </button>
            <Show when=move || device.with(|d| d.as_ref().is_some_and(|d| !d.online))>
                <button class="more danger" type="button" data-act="forget" on:click=forget>"Forget"</button>
            </Show>
        </div>
    }
}
