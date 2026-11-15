//! Home network: the router's address on it, and the addresses it hands out.

use leptos::prelude::*;

use crate::bind;
use crate::store::store;
use crate::ui::{pairs, ListField, Panel, SelectField, TextField, Toggle};

use super::wired_ports;

#[component]
pub fn Home() -> impl IntoView {
    let store = store();
    let hint = move || {
        let available: Vec<String> = wired_ports().into_iter().map(|(name, _)| name).collect();
        if available.is_empty() {
            "Separate several with commas.".to_owned()
        } else {
            format!("Separate several with commas. This machine has: {}.", available.join(", "))
        }
    };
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
    view! {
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
            <ListField label="Wired ports for the house" hint=hint bind=bind!(lan.ifaces) />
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
                                            <span class="tag">{ip}</span>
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
