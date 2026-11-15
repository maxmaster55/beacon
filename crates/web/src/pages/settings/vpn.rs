//! VPN: WireGuard, to bring your own devices home from anywhere.

use beacon_proto::net::{ClientMsg, FileKind};
use leptos::prelude::*;

use crate::bind;
use crate::fmt;
use crate::store::store;
use crate::ui::{Icon, NumberField, Panel, Switch, TextField, Toggle};

use super::FileButton;

/// Seconds since a peer's last handshake within which it counts as connected.
const CONNECTED_SECS: u64 = 180;

fn now() -> u64 {
    (js_sys::Date::now() / 1000.0) as u64
}

#[component]
pub fn Vpn() -> impl IntoView {
    let store = store();
    let ids = move || store.draft.with(|d| d.vpn.peers.iter().map(|p| p.id).collect::<Vec<_>>());
    let tag = move || {
        let connected = store.snap.with(|s| s.peers.iter().filter(|p| now().saturating_sub(p.last_seen) < CONNECTED_SECS).count());
        format!("{connected} of {} connected", ids().len())
    };
    let add = move |_| {
        store.sheet.ask_text("Add a device to the VPN", "Its name", String::new(), "Add", move |name| {
            store.request(ClientMsg::AddPeer { name });
        });
    };
    view! {
        <Panel title="VPN" tag=tag>
            <p>"WireGuard brings your own devices home from anywhere. Adding one shows a QR code to scan."</p>
            <div>
                <Toggle title="VPN" about="Listen for your devices on the internet side." bind=bind!(vpn.enabled) />
            </div>
            <div class="form wide">
                <NumberField label="Port" bind=bind!(vpn.port) />
                <TextField label="Router address inside the VPN" bind=bind!(vpn.address) />
                <TextField label="Address devices dial" bind=bind!(vpn.endpoint) placeholder="Your name on the internet" />
            </div>
            <div class="list">
                <For each=ids key=|id| *id let:id>
                    <PeerRow id=id />
                </For>
            </div>
            <div class="actions">
                <button class="primary small" type="button" data-act="add-peer" on:click=add>
                    <Icon name="plus" />
                    "Add a device"
                </button>
                <FileButton label="See the WireGuard file" kind=FileKind::Wireguard draft=true />
            </div>
        </Panel>
    }
}

#[component]
fn PeerRow(id: u32) -> impl IntoView {
    let store = store();
    let peer = Memo::new(move |_| store.draft.with(|d| d.vpn.peers.iter().find(|p| p.id == id).cloned().unwrap_or_default()));
    let status = Memo::new(move |_| store.snap.with(|s| s.peers.iter().find(|p| p.id == id).cloned()));
    let connected = move || status.with(|s| s.as_ref().is_some_and(|p| now().saturating_sub(p.last_seen) < CONNECTED_SECS));
    let about = move || {
        let address = peer.with(|p| p.address.clone());
        status.with(|s| match s {
            Some(p) if connected() => {
                format!("{address} · connected from {} · {} today", p.endpoint, fmt::size(p.today))
            }
            Some(p) if p.last_seen > 0 => format!("{address} · last connected {}", fmt::day_time(p.last_seen)),
            _ => format!("{address} · has not connected yet"),
        })
    };
    view! {
        <div class="item">
            <span class=move || if connected() { "dot" } else { "dot off" }></span>
            <span class="grow">
                <b>{move || peer.with(|p| p.name.clone())}</b>
                <span class="sub">{about}</span>
            </span>
            <button
                class="more"
                type="button"
                data-act="remove-peer"
                on:click=move |_| store.edit(|d| d.vpn.peers.retain(|p| p.id != id))
            >
                "Remove"
            </button>
            <Switch
                label=move || format!("{} may connect", peer.with(|p| p.name.clone()))
                on=Signal::derive(move || peer.with(|p| p.enabled))
                toggle=Callback::new(move |()| {
                    store.edit(|d| {
                        if let Some(p) = d.vpn.peers.iter_mut().find(|p| p.id == id) {
                            p.enabled = !p.enabled;
                        }
                    })
                })
            />
        </div>
    }
}
