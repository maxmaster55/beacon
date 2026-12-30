//! Internet: how this box reaches the provider.

use beacon_proto::net::WanMode;
use leptos::html;
use leptos::prelude::*;

use crate::bind;
use crate::store::store;
use crate::ui::sheet::{read, SheetText};
use crate::ui::{Choice, NumberField, Panel, SelectField, TextField, Toggle};

use super::wired_ports;

#[component]
pub fn Internet() -> impl IntoView {
    let store = store();
    let mode = bind!(wan.mode).memo();
    let tag = move || {
        store.snap.with(|s| {
            if s.internet.up {
                format!("Connected · {}", s.internet.address)
            } else if store.draft.with(|d| d.wan.iface.is_empty()) {
                "Not set up".to_owned()
            } else {
                "Not connected".to_owned()
            }
        })
    };
    let kind = move || {
        let up = store.snap.with(|s| s.internet.up);
        match (up, store.draft.with(|d| d.wan.iface.is_empty())) {
            (true, _) => "on",
            (false, true) => "new",
            (false, false) => "bad",
        }
    };
    let ports = Signal::derive(|| {
        let mut ports = vec![(String::new(), "Not chosen".to_owned())];
        ports.extend(wired_ports());
        ports
    });
    view! {
        <Panel title="Internet" tag=tag tag_kind=Signal::derive(kind)>
            <p>"How this box reaches your provider."</p>
            <Choice
                label="Connection type"
                bind=bind!(wan.mode)
                options=&[("dhcp", "Automatic (DHCP)"), ("static", "Fixed address"), ("pppoe", "PPPoE login"), ("shared", "Modem on the same subnet")]
                ask=ask_connection
            />
            <div class="form wide">
                <SelectField label="Network port" bind=bind!(wan.iface) options=ports />
                <NumberField label="Packet size (MTU)" bind=bind!(wan.mtu) />
                <TextField label="Hardware address to show the provider" bind=bind!(wan.mac) placeholder="The port's own" />
            </div>
            <Show when=move || mode.get() == WanMode::Static>
                <div class="form wide">
                    <TextField label="Address and size" bind=bind!(wan.address) placeholder="203.0.113.7/24" />
                    <TextField label="Gateway" bind=bind!(wan.gateway) placeholder="203.0.113.1" />
                </div>
            </Show>
            <Show when=move || mode.get() == WanMode::Pppoe>
                <div class="form wide">
                    <TextField label="User name from your provider" bind=bind!(wan.username) />
                    <TextField label="Password" bind=bind!(wan.password) secret=true />
                </div>
            </Show>
            <Show when=move || mode.get() == WanMode::Shared>
                <p>"Both sides share the home address range. Beacon provides DHCP, DNS and the device gateway; the modem keeps its internet connection. Turn off the modem's DHCP server."</p>
                <div class="form wide">
                    <TextField label="Modem address" bind=bind!(wan.gateway) placeholder="10.10.10.1" />
                </div>
            </Show>
            <div>
                <Toggle title="IPv6" about="Ask the provider for an IPv6 prefix and share it with the house." bind=bind!(wan.ipv6) />
                <Toggle
                    title="Answer pings from the internet"
                    about="Useful for monitoring from outside. Off, the router stays silent."
                    bind=bind!(wan.ping)
                />
            </div>
        </Panel>
    }
}

/// Asks for what a connection type needs before switching to it. False if
/// this one needs nothing more than is already there.
fn ask_connection(mode: &str) -> bool {
    let store = store();
    let wan = store.draft.with_untracked(|d| d.wan.clone());
    match mode {
        "shared" => {
            let gateway = NodeRef::<html::Input>::new();
            store.sheet.ask(
                "Modem on the same subnet", "Use it", false,
                move || view! {
                    <p>"Give the modem an address in the home network. Beacon will hand out the addresses on both Wi-Fi networks."</p>
                    <SheetText label="Modem address" id="conn-gateway" node_ref=gateway value=wan.gateway.clone() placeholder="10.10.10.1" required=true />
                },
                move || {
                    let gateway = read(gateway);
                    store.edit(|draft| {
                        draft.wan.mode = WanMode::Shared;
                        draft.wan.gateway = gateway;
                        draft.wan.ipv6 = false;
                    });
                },
            );
            true
        }
        "static" if wan.address.is_empty() || wan.gateway.is_empty() => {
            let (address, gateway) = (NodeRef::<html::Input>::new(), NodeRef::<html::Input>::new());
            store.sheet.ask(
                "Fixed address",
                "Use it",
                false,
                move || {
                    view! {
                        <p>"Your provider gave you these. The size is the number after the slash."</p>
                        <div class="form">
                            <SheetText label="Address and size" id="conn-address" node_ref=address value=wan.address.clone() placeholder="203.0.113.7/24" required=true />
                            <SheetText label="Gateway" id="conn-gateway" node_ref=gateway value=wan.gateway.clone() placeholder="203.0.113.1" required=true />
                        </div>
                    }
                },
                move || {
                    let (address, gateway) = (read(address), read(gateway));
                    store.edit(|draft| {
                        draft.wan.mode = WanMode::Static;
                        draft.wan.address = address;
                        draft.wan.gateway = gateway;
                    });
                },
            );
            true
        }
        "pppoe" if wan.username.is_empty() || wan.password.is_empty() => {
            let (username, password) =
                (NodeRef::<html::Input>::new(), NodeRef::<html::Input>::new());
            store.sheet.ask(
                "PPPoE login",
                "Use it",
                false,
                move || {
                    view! {
                        <p>"The login your provider gave you for the line."</p>
                        <div class="form">
                            <SheetText label="User name" id="conn-username" node_ref=username value=wan.username.clone() required=true />
                            <SheetText label="Password" id="conn-password" node_ref=password secret=true required=true />
                        </div>
                    }
                },
                move || {
                    let username = read(username);
                    // A password is taken as typed, spaces and all.
                    let password = password.get_untracked().map(|i| i.value()).unwrap_or_default();
                    store.edit(|draft| {
                        draft.wan.mode = WanMode::Pppoe;
                        draft.wan.username = username;
                        draft.wan.password = password;
                    });
                },
            );
            true
        }
        _ => false,
    }
}
