//! One device's page: what it is using, and the rules the router applies
//! to it.

use beacon_proto::net::{ClientMsg, DeviceRole, DeviceRule, Used};
use leptos::html;
use leptos::prelude::*;

use crate::fmt;
use crate::pages::devices::{ago, icon_for, medium_word, signal, toggle_block};
use crate::pages::firewall::forward_sheet;
use crate::route::go;
use crate::store::store;
use crate::ui::sheet::{read, read_select, SheetSelect, SheetText};
use crate::ui::{pairs, Icon, Panel, SetRow, Stat, Switch};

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
            store.edit(|draft| draft.rule_mut(&mac).fixed_ip.clear());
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
        let name = device.with_untracked(|d| d.as_ref().map(|d| d.name.clone()).unwrap_or_default());
        let kind = match current.own_limit() {
            Some(_) => "custom",
            None if current.unlimited => "none",
            None => "default",
        };
        let number = |mbit: u32| if mbit == 0 { String::new() } else { mbit.to_string() };
        let (down_now, up_now) = (number(current.limit_mbit), number(current.limit_up_mbit));
        let (choice, down, up) = (NodeRef::<html::Select>::new(), NodeRef::<html::Input>::new(), NodeRef::<html::Input>::new());
        let mac = mac.get_untracked();
        let own = RwSignal::new(kind == "custom");
        // What was chosen, and its two figures.
        let limits = move || {
            let number = |input| {
                let text = read(input);
                if text.is_empty() { Some(0) } else { text.parse::<u32>().ok() }
            };
            let kind = read_select(choice);
            if kind != "custom" {
                return Ok((kind, 0, 0));
            }
            match (number(down), number(up)) {
                (Some(0), Some(_)) => Err("Enter its own download limit.".to_owned()),
                (Some(down), Some(up)) => Ok((kind, down, up)),
                _ => Err("Enter whole numbers of megabits.".to_owned()),
            }
        };
        store.sheet.ask(
            format!("Speed limit for {name}"),
            "Set",
            false,
            move || {
                view! {
                    <SheetSelect
                        label="Limit"
                        id="limit-kind"
                        node_ref=choice
                        current=kind
                        options=pairs(&[("default", "The house default"), ("none", "No limit"), ("custom", "Its own")])
                        on:change=move |_| own.set(read_select(choice) == "custom")
                    />
                    <div class="form wide" hidden=move || !own.get()>
                        <SheetText label="Download, Mb/s" id="limit-down" node_ref=down value=down_now.clone() numeric=true />
                        <SheetText label="Upload, Mb/s" id="limit-up" node_ref=up value=up_now.clone() numeric=true placeholder="The same" />
                    </div>
                    <p class="note">"The house default is set under Fair sharing. A device with no limit is also never slowed for the data budget."</p>
                    <p class="note">"An access point (set under Device type) has no house default and is not one of \"every device\" the data budget slows: everything behind it would share one limit. Its own limit, or holding it back, still applies."</p>
                }
            },
            move || {
                let Ok((kind, down, up)) = limits() else { return };
                store.edit(|d| {
                    let rule = d.rule_mut(&mac);
                    rule.limit_mbit = down;
                    rule.limit_up_mbit = up;
                    rule.unlimited = kind == "none";
                });
            },
        );
        store.sheet.once(move || limits().map(|_| ()));
    };
    let default_limit = Memo::new(move |_| store.draft.with(|d| d.qos.default_limit_mbit));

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
                about=move || {
                    rule.with(|r| match (r.own_limit(), default_limit.get()) {
                        (Some((down, up)), _) if down == up => format!("At most {down} Mb/s each way."),
                        (Some((down, up)), _) => format!("At most {down} Mb/s down and {up} Mb/s up."),
                        (None, _) if r.unlimited => "No limit, not even the house default.".to_owned(),
                        (None, _) if r.role == DeviceRole::Ap => {
                            "No limit: an access point has no house default, as everything behind it would share it.".to_owned()
                        }
                        (None, 0) => "No limit. The house has no default.".to_owned(),
                        (None, mbit) => format!("The house default: at most {mbit} Mb/s each way."),
                    })
                }
            >
                <button class="more" type="button" data-act="limit" on:click=limit>"Change"</button>
            </SetRow>
            <SetRow
                title="Hold back when the allowance runs low"
                about="When the data budget runs low, it slows or cuts off the devices chosen here, as set under Data budget."
            >
                <Switch
                    label="Hold back when the allowance runs low"
                    on=Signal::derive(move || rule.with(|r| r.hold))
                    toggle=Callback::new(move |()| edit(|r| r.hold = !r.hold))
                    attr:data-act="toggle-hold"
                />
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
        let signal = d.signal_dbm.map(|dbm| format!(", {} signal ({dbm} dBm)", signal(dbm).1)).unwrap_or_default();
        vec![
            ("Address", d.ip.clone(), false),
            ("Hardware address", d.mac.clone(), true),
            // A phone with private addresses makes new ones; it is still this device.
            (
                "Also used",
                d.addresses.iter().filter(|a| **a != d.mac).cloned().collect::<Vec<_>>().join(", "),
                true,
            ),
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
                <Icon name="power" />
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
                <Icon name="arrow-right" />
                "Forward a port"
            </button>
            <Show when=move || device.with(|d| d.as_ref().is_some_and(|d| !d.online))>
                <button class="more danger" type="button" data-act="forget" on:click=forget><Icon name="trash-2" />"Forget"</button>
            </Show>
        </div>
    }
}
