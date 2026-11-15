//! Backup and versions: a copy of the settings, the files they turn into,
//! and every kept version to go back to.

use beacon_proto::net::{ClientMsg, FileKind};
use leptos::html;
use leptos::prelude::*;

use crate::fmt;
use crate::store::store;
use crate::ui::Panel;

use super::FileButton;

#[component]
pub fn Backup() -> impl IntoView {
    let store = store();
    // The versions are only sent when asked for.
    Effect::new(move |_| {
        if store.online.get() {
            let _ = store.send(&ClientMsg::Revisions);
        }
    });
    let import = move |_| {
        let json = NodeRef::<html::Textarea>::new();
        store.sheet.ask(
            "Load a copy of the settings",
            "Load",
            false,
            move || {
                view! {
                    <p>"Paste a copy made with \"Show a copy of the settings\". It becomes the draft; nothing changes until you apply."</p>
                    <label class="field">
                        <span class="field-label">"Settings"</span>
                        <textarea node_ref=json id="import-json" spellcheck="false" required></textarea>
                    </label>
                }
            },
            move || {
                let json = json.get_untracked().map(|t| t.value()).unwrap_or_default();
                store.request(ClientMsg::Import { json: json.trim().to_owned() });
            },
        );
    };
    view! {
        <Panel title="Backup">
            <p>"A copy holds every setting, including the VPN's key and your passwords. Keep it somewhere safe."</p>
            <div class="actions">
                <FileButton label="Show a copy of the settings" kind=FileKind::Export draft=true />
                <button class="more" type="button" data-act="import" on:click=import>"Load a copy"</button>
            </div>
        </Panel>
        <Panel title="What Beacon writes">
            <p>"Nothing is hidden: these are the files your settings turn into, including changes not applied yet."</p>
            <div class="actions">
                <FileButton label="Firewall (nftables)" kind=FileKind::Nftables draft=true />
                <FileButton label="Addresses and DNS (dnsmasq)" kind=FileKind::Dnsmasq draft=true />
                <FileButton label="Wi-Fi (hostapd)" kind=FileKind::Hostapd draft=true />
                <FileButton label="Network ports (systemd-networkd)" kind=FileKind::Networkd draft=true />
                <FileButton label="VPN (WireGuard)" kind=FileKind::Wireguard draft=true />
            </div>
        </Panel>
        <Panel title="Earlier versions">
            {move || {
                store.revisions.with(|list| {
                    if list.is_empty() {
                        return view! { <p>"Every time you keep a change, the settings are saved here. Nothing has been kept yet."</p> }.into_any();
                    }
                    view! {
                        <p>"Each time you kept a change. Loading one makes it the draft; nothing changes until you apply."</p>
                        <div class="list">
                            {list
                                .iter()
                                .map(|revision| {
                                    let id = revision.id;
                                    let note = if revision.note.is_empty() { "No description".to_owned() } else { revision.note.clone() };
                                    view! {
                                        <div class="item">
                                            <span class="grow"><b>{fmt::day_time(revision.time)}</b><span class="sub">{note}</span></span>
                                            <button class="more" type="button" data-act="restore" on:click=move |_| store.request(ClientMsg::Restore { id })>
                                                "Load"
                                            </button>
                                        </div>
                                    }
                                })
                                .collect_view()}
                        </div>
                    }
                        .into_any()
                })
            }}
        </Panel>
    }
}
