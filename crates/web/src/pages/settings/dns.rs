//! DNS and blocking: where names are looked up, blocklists, local names,
//! and the latest lookups.

use beacon_proto::net::{ClientMsg, Record};
use leptos::html;
use leptos::prelude::*;

use crate::bind;
use crate::fmt;
use crate::store::store;
use crate::ui::sheet::{read, SheetText};
use crate::ui::{Empty, Icon, ListField, Panel, Toggle};

/// How many of the latest lookups show before asking for all.
const LOOKUPS_SHOWN: usize = 8;

#[component]
pub fn Dns() -> impl IntoView {
    let store = store();
    // The lookups are only sent when asked for.
    Effect::new(move |_| {
        if store.online.get() {
            let _ = store.send(&ClientMsg::Lookups);
        }
    });
    let lists = move || {
        store.snap.with(|s| {
            let stats = &s.dns;
            if stats.listed == 0 {
                "The lists are fetched once this is applied.".to_owned()
            } else if stats.lists_updated == 0 {
                format!("{} names on the lists.", fmt::count(stats.listed))
            } else {
                format!("{} names on the lists, fetched {}.", fmt::count(stats.listed), fmt::day_time(stats.lists_updated))
            }
        })
    };
    let domain = move || store.draft.with(|d| d.lan.domain.clone());
    let add_record = move |_| {
        let (name, ip) = (NodeRef::<html::Input>::new(), NodeRef::<html::Input>::new());
        let domain = domain();
        store.sheet.ask(
            "Add a local name",
            "Add",
            false,
            move || {
                view! {
                    <div class="form">
                        <SheetText label="Name" id="rec-name" node_ref=name placeholder="nas.lan" required=true />
                        <SheetText label="Address" id="rec-ip" node_ref=ip placeholder="192.168.1.10" required=true />
                    </div>
                    <p class="note">{format!("Names usually end in .{domain}, like the rest of the house.")}</p>
                }
            },
            move || {
                let record = Record { name: read(name), ip: read(ip) };
                store.edit(|draft| draft.dns.records.push(record));
            },
        );
    };
    let all = RwSignal::new(false);
    let records = move || store.draft.with(|d| d.dns.records.iter().cloned().enumerate().collect::<Vec<_>>());
    view! {
        <Panel title="DNS and blocking" tag=move || format!("{} lookups today", store.snap.with(|s| fmt::count(s.dns.queries)))>
            <ListField
                label="Look names up at"
                hint="Addresses, such as 9.9.9.9 (Quad9), 1.1.1.1 (Cloudflare) or 8.8.8.8 (Google)."
                bind=bind!(dns.upstream)
            />
            <div>
                <Toggle title="Block ads and trackers" about=lists bind=bind!(dns.block_ads) />
                <Toggle title="Block adult sites" about="For every device on the network." bind=bind!(dns.block_adult) />
            </div>
            <ListField label="More blocklists" hint="Web addresses of hosts files." bind=bind!(dns.lists) />
            <div class="form wide">
                <ListField label="Never block" hint="Names the lists get wrong." bind=bind!(dns.allow) />
                <ListField label="Always block" hint="Names of your own choosing." bind=bind!(dns.deny) />
            </div>
            <div class="actions">
                <button class="more" type="button" data-act="update-lists" on:click=move |_| store.request(ClientMsg::UpdateLists)>
                    "Fetch the lists now"
                </button>
            </div>
        </Panel>
        <Panel title="Local names">
            <p>{move || format!("Names of your own that answer with an address at home. The router itself is always router.{}.", domain())}</p>
            <div class="list">
                {move || {
                    records()
                        .into_iter()
                        .map(|(index, record)| {
                            view! {
                                <div class="item">
                                    <span class="grow"><b class="mono">{record.name}</b><span class="sub">{record.ip}</span></span>
                                    <button
                                        class="more danger"
                                        type="button"
                                        data-act="remove-record"
                                        on:click=move |_| {
                                            store.edit(|d| {
                                                if index < d.dns.records.len() {
                                                    d.dns.records.remove(index);
                                                }
                                            })
                                        }
                                    >
                                        "Remove"
                                    </button>
                                </div>
                            }
                        })
                        .collect_view()
                }}
            </div>
            <Show when=move || records().is_empty()>
                <Empty text="No names yet." />
            </Show>
            <div class="actions">
                <button class="primary small" type="button" data-act="add-record" on:click=add_record>
                    <Icon name="plus" />
                    "Add a name"
                </button>
            </div>
        </Panel>
        <Panel title="Recent lookups">
            {move || {
                store.lookups.with(|lookups| {
                    if lookups.is_empty() {
                        return view! { <p>"No lookups yet."</p> }.into_any();
                    }
                    view! {
                        <div class="list">
                            {lookups
                                .iter()
                                .take(if all.get() { 40 } else { LOOKUPS_SHOWN })
                                .map(|lookup| {
                                    view! {
                                        <div class="item">
                                            <span class="grow">
                                                <b class="mono">{lookup.name.clone()}</b>
                                                <span class="sub">{format!("{} · {}", lookup.client, fmt::clock(lookup.time))}</span>
                                            </span>
                                            {lookup.blocked.then(|| view! { <span class="tag bad">"Blocked"</span> })}
                                        </div>
                                    }
                                })
                                .collect_view()}
                        </div>
                    }
                        .into_any()
                })
            }}
            <div class="actions">
                <button class="more" type="button" data-act="lookups" on:click=move |_| store.request(ClientMsg::Lookups)>"Refresh"</button>
                <Show when=move || store.lookups.with(|lookups| lookups.len() > LOOKUPS_SHOWN)>
                    <button class="more" type="button" on:click=move |_| all.update(|all| *all = !*all)>
                        {move || if all.get() { "Show fewer" } else { "Show all" }}
                    </button>
                </Show>
            </div>
        </Panel>
    }
}
