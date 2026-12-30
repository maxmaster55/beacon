//! Home network: the router's address on it, and the addresses it hands out.

use leptos::prelude::*;

use crate::bind;
use crate::store::store;
use crate::ui::{pairs, ListField, Panel, SelectField, TextField, Toggle};

use super::wired_ports;

#[component]
pub fn Home() -> impl IntoView {
    let store = store();
    let handed = move || store.snap.with(|s| s.devices.iter().filter(|d| d.online).count());
    let reserved = move || {
        store.draft.with(|d| {
            d.devices
                .iter()
                .filter(|rule| !rule.fixed_ip.is_empty())
                .map(|rule| {
                    let name = store.device(&rule.mac).map_or_else(|| rule.mac.clone(), |d| d.name);
                    (rule.mac.clone(), name, rule.fixed_ip.clone())
                })
                .collect::<Vec<_>>()
        })
    };
    // The ports this machine has, and those chosen that it does not have
    // now, such as an adapter that was pulled out: they can be switched off.
    let ports = Memo::new(move |_| {
        let mut ports = wired_ports();
        if !ports.is_empty() {
            for name in store.draft.with(|d| d.lan.ifaces.clone()) {
                if ports.iter().all(|(port, _)| *port != name) {
                    let label = format!("{name} (not found)");
                    ports.push((name, label));
                }
            }
        }
        ports
    });
    let toggle_port = move |port: String| {
        store.edit(|draft| {
            if let Some(pos) = draft.lan.ifaces.iter().position(|p| *p == port) {
                draft.lan.ifaces.remove(pos);
            } else {
                draft.lan.ifaces.push(port);
            }
        });
    };
    let preset_shared = move |_| {
        store.edit(|draft| {
            draft.wan.mode = beacon_proto::net::WanMode::Shared;
            if draft.wan.gateway.is_empty() {
                draft.wan.gateway = "10.10.10.1".into();
            }
            draft.lan.address = "10.10.10.254".into();
            draft.lan.prefix = 24;
            draft.dhcp.enabled = true;
            draft.dhcp.start = "10.10.10.50".into();
            draft.dhcp.end = "10.10.10.240".into();
        });
    };
    let preset_standard = move |_| {
        store.edit(|draft| {
            if draft.wan.mode == beacon_proto::net::WanMode::Shared {
                draft.wan.mode = beacon_proto::net::WanMode::Dhcp;
            }
            draft.lan.address = "192.168.1.1".into();
            draft.lan.prefix = 24;
            draft.dhcp.enabled = true;
            draft.dhcp.start = "192.168.1.50".into();
            draft.dhcp.end = "192.168.1.250".into();
        });
    };
    view! {
        <Panel title="Quick setup presets">
            <p>"Apply a ready-made subnet layout to the draft with one click, then pick your ports below."</p>
            <div class="actions">
                <button class="more" type="button" on:click=preset_shared>
                    "Shared 10.10.10.0/24 (Modem + APs)"
                </button>
                <button class="more" type="button" on:click=preset_standard>
                    "Standard 192.168.1.0/24 router"
                </button>
            </div>
        </Panel>
        <Panel title="Home network">
            <div class="form wide">
                <TextField label="Router address" bind=bind!(lan.address) />
                <SelectField
                    label="Network size"
                    bind=bind!(lan.prefix)
                    options=pairs(&[
                        ("24", "/24 (254 devices)"),
                        ("23", "/23 (510 devices)"),
                        ("22", "/22 (1,022 devices)"),
                        ("16", "/16 (65,534 devices)"),
                    ])
                />
                <TextField label="Local name ending" bind=bind!(lan.domain) />
            </div>
            <Show when=move || !ports.with(Vec::is_empty)>
                <div class="field">
                    <span class="field-label">"Wired ports for the house"</span>
                    <div class="filters" role="group" aria-label="Home ports">
                        {move || {
                            ports
                                .get()
                                .into_iter()
                                .map(|(name, label)| {
                                    let name_check = name.clone();
                                    let name_click = name.clone();
                                    view! {
                                        <button
                                            class="filter"
                                            type="button"
                                            aria-pressed=move || store.draft.with(|d| d.lan.ifaces.contains(&name_check)).to_string()
                                            on:click=move |_| toggle_port(name_click.clone())
                                        >
                                            {label}
                                        </button>
                                    }
                                })
                                .collect_view()
                        }}
                    </div>
                    <small>"The ports chosen here work as one switch."</small>
                </div>
            </Show>
            // By name only while Beacon has not seen the machine's ports.
            <Show when=move || ports.with(Vec::is_empty)>
                <ListField label="Wired ports for the house" hint="Separate several with commas." bind=bind!(lan.ifaces) />
            </Show>
        </Panel>
        <Panel title="Addresses" tag=move || format!("{} in use", handed())>
            <div>
                <Toggle
                    title="Hand out addresses (DHCP)"
                    about="Switch off only if another box on the network does this."
                    bind=bind!(dhcp.enabled)
                />
            </div>
            <div class="form wide">
                <TextField label="From" bind=bind!(dhcp.start) />
                <TextField label="To" bind=bind!(dhcp.end) />
                <SelectField
                    label="Keep each one for"
                    bind=bind!(dhcp.lease_hours)
                    options=pairs(&[("1", "1 hour"), ("12", "12 hours"), ("24", "1 day"), ("168", "1 week")])
                />
            </div>
        </Panel>
        <Panel title="Reserved addresses">
            {move || {
                let list = reserved();
                if list.is_empty() {
                    view! { <p>"No device has a reserved address. Open a device and switch on \"Always the same address\"."</p> }.into_any()
                } else {
                    view! {
                        <div class="list">
                            {list
                                .into_iter()
                                .map(|(mac, name, ip)| {
                                    view! {
                                        <a class="item" href=format!("#device/{mac}")>
                                            <span class="grow"><b>{name}</b><span class="sub mono">{mac.clone()}</span></span>
                                            <span class="mono">{ip}</span>
                                        </a>
                                    }
                                })
                                .collect_view()}
                        </div>
                    }
                        .into_any()
                }
            }}
        </Panel>
    }
}
