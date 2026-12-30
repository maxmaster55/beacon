//! Remote server: sends the home's traffic through a server elsewhere, so
//! that websites see its address instead of this one.

use beacon_proto::net::{ClientMsg, Fallback, FileKind, Tunnel, TunnelKind, TunnelState, TunnelUse};
use leptos::html;
use leptos::prelude::*;

use crate::bind;
use crate::pages::devices::{icon_for, shape_of};
use crate::store::store;
use crate::ui::{word, Blob, Choice, Icon, NumberField, Panel, SetRow, Switch, TextField, Toggle};

use super::FileButton;

const KINDS: [(TunnelKind, &str); 5] = [
    (TunnelKind::Reality, "REALITY"),
    (TunnelKind::Websocket, "WebSocket"),
    (TunnelKind::Trojan, "Trojan"),
    (TunnelKind::SshTls, "SSH over TLS"),
    (TunnelKind::Ssh, "SSH"),
];

/// The port a kind of server usually listens on.
fn usual_port(kind: TunnelKind) -> u16 {
    if kind == TunnelKind::Ssh {
        22
    } else {
        443
    }
}

fn say_missing(what: &str) {
    store().say(&format!("Fill in {what} first, or paste a link."));
}

/// Changes the server's details. A server that is then only half filled in
/// cannot be used, so it is switched off until it is complete.
fn edit_details(change: impl FnOnce(&mut Tunnel)) {
    let store = store();
    let was_on = store.draft.with_untracked(|d| d.tunnel.enabled);
    store.edit(|draft| {
        change(&mut draft.tunnel);
        draft.tunnel.enabled &= draft.tunnel.missing().is_none();
    });
    if was_on && store.online.get_untracked() && !store.draft.with_untracked(|d| d.tunnel.enabled) {
        store.say("Switched off until its details are filled in.");
    }
}

#[component]
pub fn Server() -> impl IntoView {
    view! {
        <Status />
        <Details />
        <Who />
        <Stopped />
    }
}

/// The switch, the way traffic goes, and whether the server answers.
#[component]
fn Status() -> impl IntoView {
    let store = store();
    let status = Memo::new(move |_| store.snap.with(|s| s.tunnel.clone()));
    let enabled = bind!(tunnel.enabled).memo();
    let tag = move || {
        status.with(|status| match (status.state, status.latency_ms) {
            (TunnelState::Off, _) => "Off".to_owned(),
            (TunnelState::Connecting, _) => "Connecting".to_owned(),
            (TunnelState::Up, Some(ms)) => format!("Connected · {ms:.0} ms"),
            (TunnelState::Up, None) => "Connected".to_owned(),
            (TunnelState::Down, _) => "Not answering".to_owned(),
        })
    };
    let kind = move || {
        status.with(|status| match status.state {
            TunnelState::Off => "",
            TunnelState::Connecting => "new",
            TunnelState::Up => "on",
            TunnelState::Down => "bad",
        })
    };
    let toggle = move |()| {
        match store.draft.with_untracked(|d| d.tunnel.missing()) {
            Some(what) if !enabled.get_untracked() => say_missing(what),
            _ => store.edit(|d| d.tunnel.enabled = !d.tunnel.enabled),
        }
    };
    let test = move |_| match store.draft.with_untracked(|d| d.tunnel.missing()) {
        Some(what) => say_missing(what),
        None => {
            store.say("Trying the server. This takes up to 10 seconds.");
            store.request(ClientMsg::TestTunnel);
        }
    };
    let who = move || {
        store.draft.with(|d| match (d.tunnel.who, d.devices.iter().filter(|r| r.tunnel).count()) {
            (TunnelUse::Everyone, _) => "Every device".to_owned(),
            (TunnelUse::Chosen, 1) => "1 device".to_owned(),
            (TunnelUse::Chosen, n) => format!("{n} devices"),
        })
    };
    let or_not_set = |text: &str| if text.is_empty() { "Not set".to_owned() } else { text.to_owned() };
    let shown = move || {
        store.draft.with(|d| match d.tunnel.kind {
            TunnelKind::Ssh => "An SSH connection".to_owned(),
            _ if !d.tunnel.sni.is_empty() => d.tunnel.sni.clone(),
            _ => or_not_set(&d.tunnel.host),
        })
    };
    let host = move || store.draft.with(|d| or_not_set(&d.tunnel.host));
    // What happens now is up to the settings in use, not the draft.
    let fallback = Memo::new(move |_| store.staged.with(|s| s.applied.tunnel.fallback));
    view! {
        <Panel title="Remote server" tag=tag tag_kind=Signal::derive(kind)>
            <p>"Sends your home's traffic through a server you rent somewhere else. Websites see that server's address instead of yours, and your provider sees one encrypted connection."</p>
            <div>
                <SetRow title="Use the remote server" about="Off means everything goes out the normal way.">
                    <Switch
                        label="Use the remote server"
                        on=enabled
                        toggle=Callback::new(toggle)
                        attr:data-act="server-use"
                    />
                </SetRow>
            </div>
            <dl class="way" aria-label="The way your traffic goes">
                <div><dt>"Home"</dt><dd>{who}</dd></div>
                <Icon name="arrow-right" />
                <div><dt>"Your provider sees"</dt><dd>{shown}</dd></div>
                <Icon name="arrow-right" />
                <div><dt>"Websites see"</dt><dd>{host}</dd></div>
            </dl>
            <Show when=move || status.with(|s| s.state == TunnelState::Down)>
                <div class=move || if fallback.get() == Fallback::Block { "notice bad" } else { "notice" } role="status">
                    <Icon name="triangle-alert" />
                    <span>
                        {move || match fallback.get() {
                            Fallback::Block => "The server is not answering, so the devices that use it have no internet. Beacon keeps trying.",
                            Fallback::Direct => "The server is not answering, so traffic goes out the normal way and your own address shows. Beacon keeps trying.",
                        }}
                    </span>
                </div>
            </Show>
            <div class="actions">
                <button class="more" type="button" data-act="server-test" on:click=test>"Test the connection"</button>
                <FileButton label="See the sing-box file" kind=FileKind::Tunnel draft=true />
            </div>
        </Panel>
    }
}

/// How to reach the server: from a link, or by hand.
#[component]
fn Details() -> impl IntoView {
    let kind = bind!(tunnel.kind).memo();
    let is = move |wanted: TunnelKind| kind.get() == wanted;
    let pick = |kind: TunnelKind| {
        edit_details(|tunnel| {
            // The usual port of the kind, unless another was chosen.
            if tunnel.port == usual_port(tunnel.kind) {
                tunnel.port = usual_port(kind);
            }
            tunnel.kind = kind;
        });
    };
    // Known by its key, a server takes any name.
    let any_name = Memo::new(move |_| {
        store().draft.with(|d| match d.tunnel.kind {
            TunnelKind::Trojan | TunnelKind::Websocket => !d.tunnel.pin.is_empty(),
            kind => kind == TunnelKind::SshTls,
        })
    });
    let ssh = move || kind.get().is_ssh();
    let no_key = Memo::new(move |_| store().draft.with(|d| d.tunnel.private_key.is_empty()));
    view! {
        <Panel title="Server details">
            <div class="actions">
                <button class="primary small" type="button" data-act="server-link" on:click=|_| link_sheet()>
                    <Icon name="link" />
                    "Paste a link"
                </button>
                <button class="more" type="button" data-act="server-setup" on:click=|_| setup_sheet()>"Set up a new server"</button>
            </div>
            <p>"Paste the link your server gave you, or fill it in by hand."</p>
            <div class="filters" role="group" aria-label="Kind of tunnel">
                {KINDS
                    .iter()
                    .map(|&(value, label)| {
                        view! {
                            <button
                                class="filter"
                                type="button"
                                data-act="server-kind"
                                data-value=word(&value)
                                aria-pressed=move || is(value).to_string()
                                on:click=move |_| pick(value)
                            >
                                {label}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <p>
                {move || match kind.get() {
                    TunnelKind::Reality => "Best for masking. It looks like a visit to a real website, needs no domain of your own, and Beacon still checks that it is your server. It takes one site name, the one the server was set up with.",
                    TunnelKind::Websocket => "Looks like a website with live updates. Set up with the command here, it takes any site name, and you change the name only in Beacon. With a domain and a certificate it also works behind a CDN. It masks less than REALITY: someone who connects to your server to check finds no such website there.",
                    TunnelKind::Trojan => "Ordinary HTTPS with a password. Set up with the command here, it takes any site name, and you change the name only in Beacon. It masks less than REALITY: someone who connects to your server to check finds no such website there.",
                    TunnelKind::SshTls => "SSH inside ordinary HTTPS. It takes any site name, and you change the name only in Beacon. Set it up with the command here: your own SSH login on the server stays as it is. It masks less than REALITY, is slower than the others, and carries no UDP: some calls and games will not work.",
                    TunnelKind::Ssh => "Works with any Linux server as it is. It is encrypted but easy to recognise as SSH, and carries no UDP: some calls and games will not work.",
                }}
            </p>
            <div class="form wide">
                <TextField label="Name" bind=bind!(tunnel.name) placeholder="Dubai" />
                <TextField label="Server address" bind=bind!(tunnel.host) placeholder="203.0.113.24" />
                <NumberField label="Port" bind=bind!(tunnel.port) />
            </div>
            <Show when=move || !is(TunnelKind::Ssh)>
                <TextField
                    label="Site name to show (SNI)"
                    bind=bind!(tunnel.sni)
                    hint=move || {
                        if is(TunnelKind::Reality) {
                            "What anyone watching the line sees. It must be the one your server was set up with."
                        } else if any_name.get() {
                            "What anyone watching the line sees. Type any name you like: nothing changes on the server."
                        } else {
                            "What anyone watching the line sees. The server's certificate must be for this name. Empty: the server's address."
                        }
                    }
                />
            </Show>
            <div class="form wide">
                {move || match kind.get() {
                    TunnelKind::Reality => view! {
                        <TextField label="User ID" bind=bind!(tunnel.id) secret=true />
                        <TextField label="Server's public key" bind=bind!(tunnel.public_key) />
                        <TextField label="Short ID" bind=bind!(tunnel.short_id) />
                    }.into_any(),
                    TunnelKind::Websocket => view! {
                        <TextField label="User ID" bind=bind!(tunnel.id) secret=true />
                        <TextField label="Path" bind=bind!(tunnel.path) />
                        <TextField label="Host header" bind=bind!(tunnel.host_header) placeholder="The same as the site name" />
                    }.into_any(),
                    TunnelKind::Trojan => view! {
                        <TextField label="Password" bind=bind!(tunnel.password) secret=true />
                    }.into_any(),
                    TunnelKind::Ssh | TunnelKind::SshTls => view! {
                        <TextField label="User name" bind=bind!(tunnel.user) />
                        <TextField label="Password" bind=bind!(tunnel.password) secret=true />
                    }.into_any(),
                }}
            </div>
            <Show when=move || matches!(kind.get(), TunnelKind::Trojan | TunnelKind::Websocket | TunnelKind::SshTls)>
                <TextField
                    label="Server's key fingerprint"
                    bind=bind!(tunnel.pin)
                    hint=move || {
                        if is(TunnelKind::SshTls) {
                            "Comes with the link. Empty: any certificate will do, and Beacon knows your server by its host key alone."
                        } else {
                            "Comes with the link. Beacon knows your server by it, so any site name works. Empty: the certificate must be for the site name."
                        }
                    }
                />
            </Show>
            <Show when=move || is(TunnelKind::Reality)>
                <div>
                    <Toggle
                        title="Vision"
                        about="Hides the pattern of a secure connection inside another. The server must have it on too."
                        bind=bind!(tunnel.vision)
                    />
                </div>
            </Show>
            <Show when=ssh>
                <TextField
                    label="Server's host key"
                    bind=bind!(tunnel.host_key)
                    hint="Proves it is your server. It comes with the link, or the command ssh-keyscan and its address shows it."
                />
                <div>
                    <SetRow
                        title="Private key"
                        about=move || {
                            if no_key.get() {
                                "None. The password is used."
                            } else {
                                "One is stored, and is used instead of the password."
                            }
                        }
                    >
                        <button class="more" type="button" data-act="server-key" on:click=|_| key_sheet()>
                            {move || if no_key.get() { "Add a key" } else { "Change" }}
                        </button>
                    </SetRow>
                </div>
            </Show>
        </Panel>
    }
}

/// What a sheet's large text box holds, trimmed.
fn read_area(area: NodeRef<html::Textarea>) -> String {
    area.get_untracked().map(|a| a.value().trim().to_owned()).unwrap_or_default()
}

fn link_sheet() {
    let store = store();
    let link = NodeRef::<html::Textarea>::new();
    store.sheet.ask(
        "Paste a link",
        "Use this link",
        false,
        move || {
            view! {
                <p>"Links that start with vless://, trojan:// or ssh:// work. A link is a key to your server: keep it to yourself."</p>
                <label class="field">
                    <span class="field-label">"Link"</span>
                    <textarea class="short" node_ref=link id="server-link" spellcheck="false" autocomplete="off" required></textarea>
                </label>
            }
        },
        move || store.request(ClientMsg::TunnelLink { link: read_area(link) }),
    );
}

fn setup_sheet() {
    let store = store();
    let (kind, sni) = store.draft.with_untracked(|d| (d.tunnel.kind, d.tunnel.sni.clone()));
    let sni = if sni.is_empty() { "www.example.com".to_owned() } else { sni };
    let any_name = matches!(kind, TunnelKind::Trojan | TunnelKind::Websocket | TunnelKind::SshTls);
    let options = match kind {
        TunnelKind::Trojan => "--trojan".to_owned(),
        TunnelKind::Websocket => "--websocket".to_owned(),
        TunnelKind::SshTls => "--ssh-tls".to_owned(),
        _ => format!("--sni {sni}"),
    };
    store.sheet.show("Set up a new server", move || {
        view! {
            <p>"Rent a small Debian or Ubuntu server in the place you want to come out. Log in to it and run this:"</p>
            <pre class="file wrap" tabindex="0">
                "curl -fsSL https://raw.githubusercontent.com/maxmaster55/beacon/main/scripts/beacon-server.sh | sudo sh -s -- "
                {options.clone()}
            </pre>
            <p>
                {if any_name {
                    "This one takes any site name: you choose the name here. It runs beside the other kinds on the same server, each on a port of its own. If port 443 is taken there, add --port 8443 or another free one."
                } else {
                    "Put a website you choose after --sni. That name is what anyone watching the line sees, and it stays fixed. A well-known site that supports TLS 1.3 and is hosted near your server fits best. To change the name whenever you like, close this and choose Trojan, WebSocket or SSH over TLS first."
                }}
            </p>
            <p>"It installs sing-box, makes keys that exist only on that server, and prints a link. Paste the link here."</p>
        }
    });
}

fn key_sheet() {
    let key = NodeRef::<html::Textarea>::new();
    store().sheet.ask(
        "SSH private key",
        "Save",
        false,
        move || {
            view! {
                <p>"The whole file, from BEGIN to END. A key with a passphrase does not work. Leave it empty to use the password. Beacon stores it and does not show it again."</p>
                <label class="field">
                    <span class="field-label">"Private key"</span>
                    <textarea node_ref=key id="server-key" spellcheck="false" autocomplete="off"></textarea>
                </label>
            }
        },
        move || {
            let mut key = read_area(key);
            if !key.is_empty() {
                // A key file ends with a new line, or it cannot be read.
                key.push('\n');
            }
            edit_details(|tunnel| tunnel.private_key = key);
        },
    );
}

#[component]
fn Who() -> impl IntoView {
    let store = store();
    let who = bind!(tunnel.who).memo();
    let macs = Memo::new(move |_| store.snap.with(|s| s.devices.iter().map(|d| d.mac.clone()).collect::<Vec<_>>()));
    view! {
        <Panel title="Who goes through it">
            <Choice
                label="Who goes through it"
                bind=bind!(tunnel.who)
                options=&[("everyone", "Everyone"), ("chosen", "Only devices I choose")]
            />
            <Show when=move || who.get() == TunnelUse::Chosen>
                <div class="list" hidden=move || macs.with(Vec::is_empty)>
                    <For each=move || macs.get() key=|mac| mac.clone() let:mac>
                        <DeviceRow mac=mac />
                    </For>
                </div>
                <p class="empty" hidden=move || !macs.with(Vec::is_empty)>
                    "No devices have been seen yet. They appear here as they join the network."
                </p>
                <p>"A device is known by its hardware address. A phone that uses a private address for your Wi-Fi keeps its place here only while that address stays the same."</p>
            </Show>
            <div>
                <Toggle title="Guest Wi-Fi too" about="Guests use the normal way out unless this is on." bind=bind!(tunnel.guests) />
            </div>
        </Panel>
    }
}

/// A device that may be chosen to use the server.
#[component]
fn DeviceRow(mac: String) -> impl IntoView {
    let store = store();
    let device = Memo::new({
        let mac = mac.clone();
        move |_| store.snap.with(|s| s.devices.iter().find(|d| d.mac == mac).cloned().unwrap_or_default())
    });
    let chosen = Memo::new({
        let mac = mac.clone();
        move |_| store.draft.with(|d| d.rule_for(&mac).is_some_and(|r| r.tunnel))
    });
    let toggle_mac = mac.clone();
    view! {
        <div class="item">
            <Blob index=shape_of(&mac) lively=chosen icon=Signal::derive(move || device.with(|d| icon_for(&d.kind))) />
            <span class="grow">
                <b>{move || device.with(|d| d.name.clone())}</b>
                <span class="sub">{move || device.with(|d| d.ip.clone())}</span>
            </span>
            <Switch
                label=move || format!("{} uses the remote server", device.with(|d| d.name.clone()))
                on=chosen
                toggle=Callback::new(move |()| {
                    store.edit(|d| {
                        let rule = d.rule_mut(&toggle_mac);
                        rule.tunnel = !rule.tunnel;
                    })
                })
                attr:data-act="server-device"
                attr:data-mac=mac
            />
        </div>
    }
}

/// What happens while the server does not answer, and what always goes
/// around it.
#[component]
fn Stopped() -> impl IntoView {
    let fallback = bind!(tunnel.fallback).memo();
    view! {
        <Panel title="If the server stops answering">
            <Choice
                label="If the server stops answering"
                bind=bind!(tunnel.fallback)
                options=&[("block", "Stop the internet"), ("direct", "Use the normal way out")]
            />
            <p>
                {move || match fallback.get() {
                    Fallback::Block => "Nothing leaves with your own address. Devices wait until the server is back.",
                    Fallback::Direct => "The internet keeps working, but websites and your provider see your traffic as usual until the server is back. A little can also slip out while the tunnel starts.",
                }}
            </p>
            <div>
                <Toggle
                    title="Look up names through the server"
                    about="Otherwise your DNS servers see your own address, and your provider can see which sites you open. Ad blocking works either way."
                    bind=bind!(tunnel.dns)
                />
            </div>
            <p>"Devices that use the server get no IPv6 internet, because it would go around the tunnel. The router's own traffic, such as blocklists, always goes out the normal way."</p>
        </Panel>
    }
}
