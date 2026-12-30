//! The firewall page: port forwards, the rules between zones, and today's
//! figures.

use beacon_proto::net::{Action, ClientMsg, FileKind, Forward, Proto, Rule, Zone};
use leptos::html;
use leptos::prelude::*;

use crate::fmt;
use crate::pages::devices::{icon_for, shape_of};
use crate::store::store;
use crate::ui::sheet::{read, read_select, SheetSelect, SheetText};
use crate::ui::{pairs, word, Blob, Icon, Stat, Switch, Tag};

const PROTOS: [(&str, &str); 3] = [("tcp", "TCP"), ("udp", "UDP"), ("both", "TCP and UDP")];
const ZONES: [(&str, &str); 5] = [
    ("home", "Home"),
    ("internet", "Internet"),
    ("guest", "Guest Wi-Fi"),
    ("vpn", "VPN"),
    ("router", "The router itself"),
];

fn zone_word(zone: Zone) -> &'static str {
    match zone {
        Zone::Home => "Home",
        Zone::Internet => "Internet",
        Zone::Guest => "Guest Wi-Fi",
        Zone::Vpn => "VPN",
        Zone::Router => "router",
    }
}

fn proto_word(proto: Proto) -> &'static str {
    match proto {
        Proto::Tcp => "TCP",
        Proto::Udp => "UDP",
        Proto::Both => "TCP and UDP",
    }
}

/// A device's name for an address, or the address.
fn who(ip: &str) -> String {
    store()
        .snap
        .with(|s| s.devices.iter().find(|d| d.ip == ip).map(|d| d.name.clone()))
        .unwrap_or_else(|| ip.to_owned())
}

#[component]
pub fn Firewall() -> impl IntoView {
    let store = store();
    let open = Memo::new(move |_| {
        store.draft.with(|d| d.firewall.forwards.iter().filter(|f| f.enabled).count() + usize::from(d.vpn.enabled))
    });
    view! {
        <div class="page" data-page="firewall">
            <div class="apps-head enter"><h1>"Firewall"</h1></div>
            <section class="stats enter" style="--i:1" aria-label="Firewall today">
                <Stat tone="s1 short" label="Dropped from the internet today">
                    <div class="stat-num">
                        <span id="fw-dropped">{move || store.snap.with(|s| fmt::count(s.firewall.dropped))}</span>
                        <small>"packets"</small>
                    </div>
                </Stat>
                <Stat tone="s2 short" label="Open to the internet">
                    <div class="stat-num">
                        <span id="fw-open">{move || open.get()}</span>
                        <small id="fw-open-unit">{move || if open.get() == 1 { "port" } else { "ports" }}</small>
                    </div>
                </Stat>
                <Stat tone="s3 short" label="Connections right now">
                    <div class="stat-num"><span id="fw-conns">{move || store.snap.with(|s| fmt::count(s.firewall.connections))}</span></div>
                </Stat>
            </section>
            <Forwards />
            <div class="row top">
                <Rules />
                <section class="panel grow2 enter" style="--i:4" aria-label="How changes are applied">
                    <h2>"Changes cannot lock you out"</h2>
                    <p>"Nothing you change touches the router until you press Apply. Beacon then loads the new settings and waits a minute for you to press Keep."</p>
                    <p>"If this page cannot reach the router any more, nobody presses Keep, and the earlier settings come back by themselves."</p>
                    <div class="actions">
                        <button
                            class="more"
                            type="button"
                            data-act="show-file"
                            data-file="nftables"
                            on:click=move |_| store.request(ClientMsg::ShowFile { kind: FileKind::Nftables, draft: false })
                        >
                            "See the firewall file"
                        </button>
                        <a class="more" href="#settings/backup">"Earlier versions"</a>
                    </div>
                </section>
            </div>
        </div>
    }
}

#[component]
fn Forwards() -> impl IntoView {
    let store = store();
    let ids = move || store.draft.with(|d| d.firewall.forwards.iter().map(|f| f.id).collect::<Vec<_>>());
    view! {
        <section class="panel enter" style="--i:2" aria-label="Port forwards">
            <div class="panel-head">
                <h2>"Port forwards"</h2>
                <button class="primary small" type="button" data-act="add-forward" on:click=move |_| forward_sheet(None, String::new())>
                    <Icon name="plus" />
                    "Add a forward"
                </button>
            </div>
            <p>"A forward lets the internet reach one device in your home on one port. Everything else stays closed."</p>
            <div class="list" id="forwards">
                <For each=ids key=|id| *id let:id>
                    <ForwardRow id=id index=Signal::derive(move || ids().iter().position(|i| *i == id).unwrap_or(0)) />
                </For>
            </div>
            <p class="empty" id="forwards-empty" hidden=move || !ids().is_empty()>
                "Nothing is forwarded. The internet cannot start a connection to any device at home."
            </p>
        </section>
    }
}

#[component]
fn ForwardRow(id: u32, #[prop(into)] index: Signal<usize>) -> impl IntoView {
    let store = store();
    let forward = Memo::new(move |_| {
        store.draft.with(|d| d.firewall.forwards.iter().find(|f| f.id == id).cloned().unwrap_or_default())
    });
    let pending = Memo::new(move |_| {
        let now = forward.get();
        store.staged.with(|s| s.applied.firewall.forwards.iter().find(|f| f.id == id) != Some(&now))
    });
    let enabled = Memo::new(move |_| forward.with(|f| f.enabled));
    // The device it leads to, in its own shape and with its own icon.
    let target = Memo::new(move |_| {
        let to = forward.with(|f| f.to.clone());
        store.snap.with(|s| s.devices.iter().find(|d| d.ip == to).map(|d| (d.mac.clone(), d.kind.clone())))
    });
    let shape = Signal::derive(move || target.with(|t| t.as_ref().map_or(0, |(mac, _)| shape_of(mac))));
    let icon = Signal::derive(move || target.with(|t| icon_for(t.as_ref().map_or("", |(_, kind)| kind))));
    let path = move || format!("firewall.forwards.{}.enabled", index.get());
    view! {
        <div class="item wide">
            <Blob index=shape lively=enabled icon=icon />
            <span class="grow">
                <b>{move || forward.with(|f| f.name.clone())}</b>
                <span class="sub">
                    {move || forward.with(|f| format!("To {}", who(&f.to)))}
                </span>
            </span>
            <span class="more-facts">
            <span
                class="route"
                role="img"
                aria-label=move || forward.with(|f| format!("Internet port {} to port {}", f.port, f.to_port))
            >
                {move || forward.with(|f| f.port)}
                <Icon name="arrow-right" />
                {move || forward.with(|f| f.to_port)}
            </span>
            <Show when=move || pending.get()>
                <Tag text="Not applied yet" kind="new" />
            </Show>
            <Tag text=move || proto_word(forward.with(|f| f.proto)).to_owned() />
            <button class="more" type="button" data-act="edit-forward" on:click=move |_| forward_sheet(Some(forward.get_untracked()), String::new())>
                "Edit"
            </button>
            </span>
            <Switch
                label=move || format!("Forward {}", forward.with(|f| f.name.clone()))
                on=enabled
                toggle=Callback::new(move |()| {
                    store.edit(|d| {
                        if let Some(f) = d.firewall.forwards.iter_mut().find(|f| f.id == id) {
                            f.enabled = !f.enabled;
                        }
                    })
                })
                attr:data-toggle=path
            />
        </div>
    }
}

/// Asks for a forward's details: a new one, or `existing` to edit. `to` is
/// the address a new one points at, when it is known.
pub fn forward_sheet(existing: Option<Forward>, to: String) {
    let store = store();
    let editing = existing.is_some();
    let forward = existing.unwrap_or_else(|| Forward {
        id: store.draft.with_untracked(|d| d.next_id()),
        to,
        enabled: true,
        ..Forward::default()
    });
    // Devices with an address, to pick from.
    let mut devices: Vec<(String, String)> = store.snap.with_untracked(|s| {
        s.devices
            .iter()
            .filter(|d| !d.ip.is_empty())
            .map(|d| (d.ip.clone(), format!("{} ({})", d.name, d.ip)))
            .collect()
    });
    devices.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    let (name, port, to_port) = (NodeRef::<html::Input>::new(), NodeRef::<html::Input>::new(), NodeRef::<html::Input>::new());
    let (to_select, proto) = (NodeRef::<html::Select>::new(), NodeRef::<html::Select>::new());
    let number = |n: u16| if n == 0 { String::new() } else { n.to_string() };
    let shown = forward.clone();
    // Both ports; one left empty on the device's side is the same.
    let ports = move || {
        let parse = |text: String| text.parse::<u16>().ok().filter(|port| *port > 0);
        let port = parse(read(port)).ok_or("Enter the internet-side port, from 1 to 65535.")?;
        let to_port = match read(to_port) {
            text if text.is_empty() => port,
            text => parse(text).ok_or("Enter the device's port, from 1 to 65535.")?,
        };
        Ok::<_, String>((port, to_port))
    };
    let body = move || {
        let f = shown.clone();
        let id = f.id;
        view! {
            <div class="form">
                <SheetText label="Name" id="f-name" node_ref=name value=f.name.clone() placeholder="Jellyfin" required=true />
                <SheetSelect label="Device" id="f-to" node_ref=to_select current=f.to.clone() options=devices.clone() />
                <div class="form wide">
                    <SheetText label="Port on the internet side" id="f-port" node_ref=port value=number(f.port) numeric=true required=true />
                    <SheetText label="Port on the device" id="f-to-port" node_ref=to_port value=number(f.to_port) numeric=true placeholder="The same" />
                </div>
                <SheetSelect label="Protocol" id="f-proto" node_ref=proto current=word(&f.proto) options=pairs(&PROTOS) />
                <Show when=move || editing>
                    <button
                        class="more danger"
                        type="button"
                        data-act="remove-forward"
                        on:click=move |_| {
                            store.sheet.close();
                            store.edit(|d| d.firewall.forwards.retain(|f| f.id != id));
                        }
                    >
                        <Icon name="trash-2" />
                        "Remove this forward"
                    </button>
                </Show>
            </div>
        }
    };
    store.sheet.ask(
        if editing { "Edit the forward" } else { "Forward a port" },
        "Save",
        false,
        body,
        move || {
            let Ok((port, to_port)) = ports() else { return };
            let saved = Forward {
                id: forward.id,
                name: read(name),
                proto: serde_json::from_value(read_select(proto).into()).unwrap_or_default(),
                port,
                to: read_select(to_select),
                to_port,
                enabled: forward.enabled,
            };
            store.edit(|draft| {
                let list = &mut draft.firewall.forwards;
                match list.iter_mut().find(|f| f.id == saved.id) {
                    Some(slot) => *slot = saved,
                    None => list.push(saved),
                }
            });
        },
    );
    store.sheet.once(move || ports().map(|_| ()));
}

/// The built-in rules, in words: (action, bad, title, about).
fn built_in() -> Vec<(&'static str, bool, &'static str, String)> {
    store().draft.with(|draft| {
        let except = match (draft.wan.ping, draft.vpn.enabled) {
            (true, true) => format!("Except pings and the VPN on port {}", draft.vpn.port),
            (true, false) => "Except pings".to_owned(),
            (false, true) => format!("Except the VPN on port {}", draft.vpn.port),
            (false, false) => "No exceptions".to_owned(),
        };
        let mut rules = vec![
            ("Allow", false, "Home to internet", "Everything going out, behind the router's address".to_owned()),
            ("Drop", true, "Internet to router", except),
            ("Drop", true, "Internet to home", "Except the port forwards above".to_owned()),
        ];
        if draft.wifi.guest.enabled {
            rules.push(("Reject", true, "Guest Wi-Fi to home", "Guests reach the internet only".to_owned()));
        }
        if draft.vpn.enabled {
            rules.push(("Allow", false, "VPN to home", "Your own devices, from anywhere".to_owned()));
        }
        rules
    })
}

#[component]
fn Rules() -> impl IntoView {
    let store = store();
    let ids = move || store.draft.with(|d| d.firewall.rules.iter().map(|r| r.id).collect::<Vec<_>>());
    view! {
        <section class="panel grow3 enter" style="--i:3" aria-label="Rules">
            <div class="panel-head">
                <h2>"Rules between zones"</h2>
                <button class="primary small" type="button" data-act="add-rule" on:click=move |_| rule_sheet(None)>
                    <Icon name="plus" />
                    "Add a rule"
                </button>
            </div>
            <div class="list" id="rules">
                {move || {
                    built_in()
                        .into_iter()
                        .map(|(action, bad, title, about)| {
                            view! {
                                <div class="item">
                                    <span class=if bad { "tag verdict bad" } else { "tag verdict on" }>{action}</span>
                                    <span class="grow"><b>{title}</b><span class="sub">{about}</span></span>
                                    <span class="sub">"Built in"</span>
                                </div>
                            }
                        })
                        .collect_view()
                }}
                <For each=ids key=|id| *id let:id>
                    <RuleRow id=id index=Signal::derive(move || ids().iter().position(|i| *i == id).unwrap_or(0)) />
                </For>
            </div>
        </section>
    }
}

#[component]
fn RuleRow(id: u32, #[prop(into)] index: Signal<usize>) -> impl IntoView {
    let store = store();
    let rule = Memo::new(move |_| store.draft.with(|d| d.firewall.rules.iter().find(|r| r.id == id).cloned().unwrap_or_default()));
    let words = move || {
        rule.with(|rule| {
            let (word, bad) = match rule.action {
                Action::Allow => ("Allow", false),
                Action::Drop => ("Drop", true),
                Action::Reject => ("Reject", true),
            };
            let mut about = format!("{} to {}", zone_word(rule.from), zone_word(rule.to));
            if !rule.source.is_empty() {
                about.push_str(&format!(", from {}", who(&rule.source)));
            }
            if !rule.dest.is_empty() {
                about.push_str(&format!(", to {}", who(&rule.dest)));
            }
            match (rule.proto, rule.port) {
                (Some(proto), 0) => about.push_str(&format!(", {}", proto_word(proto))),
                (Some(proto), port) => about.push_str(&format!(", {} port {port}", proto_word(proto))),
                (None, _) => {}
            }
            (word, bad, about)
        })
    };
    view! {
        <div class="item">
            <span class=move || if words().1 { "tag verdict bad" } else { "tag verdict on" }>{move || words().0}</span>
            <span class="grow">
                <b>{move || rule.with(|r| r.name.clone())}</b>
                <span class="sub">{move || words().2}</span>
            </span>
            <span class="end">
            <button class="more" type="button" data-act="edit-rule" on:click=move |_| rule_sheet(Some(rule.get_untracked()))>"Edit"</button>
            <Switch
                label=move || rule.with(|r| r.name.clone())
                on=Signal::derive(move || rule.with(|r| r.enabled))
                toggle=Callback::new(move |()| {
                    store.edit(|d| {
                        if let Some(r) = d.firewall.rules.iter_mut().find(|r| r.id == id) {
                            r.enabled = !r.enabled;
                        }
                    })
                })
                attr:data-toggle=move || format!("firewall.rules.{}.enabled", index.get())
            />
            </span>
        </div>
    }
}

fn rule_sheet(existing: Option<Rule>) {
    let store = store();
    let editing = existing.is_some();
    let rule = existing.unwrap_or_else(|| Rule {
        id: store.draft.with_untracked(|d| d.next_id()),
        to: Zone::Internet,
        enabled: true,
        ..Rule::default()
    });
    let mut protos = vec![("any".to_owned(), "Any".to_owned())];
    protos.extend(pairs(&PROTOS));
    let actions = pairs(&[("drop", "Drop silently"), ("reject", "Refuse"), ("allow", "Allow")]);
    let (name, source, dest, port) = (
        NodeRef::<html::Input>::new(),
        NodeRef::<html::Input>::new(),
        NodeRef::<html::Input>::new(),
        NodeRef::<html::Input>::new(),
    );
    let (action, from, to, proto) = (
        NodeRef::<html::Select>::new(),
        NodeRef::<html::Select>::new(),
        NodeRef::<html::Select>::new(),
        NodeRef::<html::Select>::new(),
    );
    let shown = rule.clone();
    let one_port = move || match read(port) {
        text if text.is_empty() => Ok(0),
        text => text.parse::<u16>().map_err(|_| "Enter a port from 1 to 65535, or nothing for any.".to_owned()),
    };
    let body = move || {
        let r = shown.clone();
        let id = r.id;
        view! {
            <div class="form">
                <SheetText label="Name" id="r-name" node_ref=name value=r.name.clone() placeholder="Camera stays home" required=true />
                <SheetSelect label="What to do" id="r-action" node_ref=action current=word(&r.action) options=actions.clone() />
                <div class="form wide">
                    // Rules cannot start at the router.
                    <SheetSelect label="From" id="r-from" node_ref=from current=word(&r.from) options=pairs(&ZONES[..4]) />
                    <SheetSelect label="To" id="r-to" node_ref=to current=word(&r.to) options=pairs(&ZONES) />
                </div>
                <div class="form wide">
                    <SheetText label="Only from this address" id="r-source" node_ref=source value=r.source.clone() placeholder="Any" />
                    <SheetText label="Only to this address" id="r-dest" node_ref=dest value=r.dest.clone() placeholder="Any" />
                </div>
                <div class="form wide">
                    <SheetSelect
                        label="Protocol"
                        id="r-proto"
                        node_ref=proto
                        current=r.proto.map_or_else(|| "any".to_owned(), |p| word(&p))
                        options=protos.clone()
                    />
                    <SheetText
                        label="Port"
                        id="r-port"
                        node_ref=port
                        value=if r.port == 0 { String::new() } else { r.port.to_string() }
                        numeric=true
                        placeholder="Any"
                    />
                </div>
                <Show when=move || editing>
                    <button
                        class="more danger"
                        type="button"
                        data-act="remove-rule"
                        on:click=move |_| {
                            store.sheet.close();
                            store.edit(|d| d.firewall.rules.retain(|r| r.id != id));
                        }
                    >
                        <Icon name="trash-2" />
                        "Remove this rule"
                    </button>
                </Show>
            </div>
        }
    };
    store.sheet.ask(
        if editing { "Edit the rule" } else { "Add a rule" },
        "Save",
        false,
        body,
        move || {
            let Ok(port) = one_port() else { return };
            let pick = |select| serde_json::Value::from(read_select(select));
            let saved = Rule {
                id: rule.id,
                name: read(name),
                action: serde_json::from_value(pick(action)).unwrap_or_default(),
                from: serde_json::from_value(pick(from)).unwrap_or_default(),
                to: serde_json::from_value(pick(to)).unwrap_or_default(),
                source: read(source),
                dest: read(dest),
                proto: serde_json::from_value(pick(proto)).ok(),
                port,
                enabled: rule.enabled,
            };
            store.edit(|draft| {
                let list = &mut draft.firewall.rules;
                match list.iter_mut().find(|r| r.id == saved.id) {
                    Some(slot) => *slot = saved,
                    None => list.push(saved),
                }
            });
        },
    );
    store.sheet.once(move || one_port().map(|_| ()));
}
