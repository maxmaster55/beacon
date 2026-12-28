//! Filter bypass: getting HTTPS past the provider's filters without a
//! server elsewhere.

use beacon_proto::net::{ClientMsg, DisguiseMethod};
use leptos::html;
use leptos::prelude::*;

use crate::bind;
use crate::fmt;
use crate::store::store;
use crate::ui::sheet::{read, SheetText};
use crate::ui::{Choice, ListField, NumberField, Panel, TextField, Toggle};

const METHODS: &[(&str, &str)] = &[("split", "Split"), ("reorder", "Split, last part first"), ("decoy", "Decoy first")];

#[component]
pub fn Disguise() -> impl IntoView {
    let store = store();
    let method = bind!(disguise.method).memo();
    let tag = move || match store.snap.with(|s| s.disguised) {
        Some(1) => "1 connection so far".to_owned(),
        Some(done) => format!("{} connections so far", fmt::count(done)),
        None if store.staged.with(|s| s.applied.disguise.enabled) => "Not running".to_owned(),
        None => "Off".to_owned(),
    };
    let about = move || match method.get() {
        DisguiseMethod::Split => "The site's name goes out in two packets, so a filter that reads one at a time does not see it. Try this first.",
        DisguiseMethod::Reorder => "The same, with the last packet sent first. For filters that put packets together again.",
        DisguiseMethod::Decoy => "A harmless packet that names another site goes first, then the real ones, last first. The strongest, and the one most likely to trouble a site.",
    };
    let find = move |_| {
        let site = NodeRef::<html::Input>::new();
        store.sheet.ask(
            "Find what works",
            "Try it",
            false,
            move || {
                view! {
                    <div class="form">
                        <SheetText label="A site that is blocked" id="find-site" node_ref=site placeholder="www.example.com" required=true />
                    </div>
                    <p class="note">"Beacon tries each way on your own line, and fills in the first that opens the site. It takes up to a minute, and nothing changes until you press Apply."</p>
                }
            },
            move || {
                store.say("Trying each way. This takes up to a minute.");
                store.request(ClientMsg::FindDisguise { site: read(site) });
            },
        );
    };
    view! {
        <Panel title="Filter bypass" tag=tag>
            <p>
                "Some providers block sites by reading the site's name at the start of each secure connection. Beacon can send that part so the filter does not recognise it. It needs no server and costs no speed."
            </p>
            <div>
                <Toggle title="Get past site filters" about="For every device in the house, guests and VPN devices too." bind=bind!(disguise.enabled) />
                <Toggle
                    title="Refuse QUIC"
                    about="Browsers then use the older kind of connection, which is the kind this works on."
                    bind=bind!(disguise.no_quic)
                />
            </div>
            <div class="actions">
                <button class="more" type="button" data-act="find-disguise" on:click=find>"Find what works"</button>
            </div>
            <ListField
                label="Only for these sites"
                hint="Names such as example.com, which stands for www.example.com too. Empty for every site."
                bind=bind!(disguise.sites)
            />
            <p class="note">
                "This opens sites; it does not give privacy. The provider still sees which addresses you connect to, and a site whose address is blocked stays blocked. For both, use the "
                <a href="#settings/server">"remote server"</a> "."
            </p>
        </Panel>
        <Panel title="How it is done">
            <Choice label="How it is done" bind=bind!(disguise.method) options=METHODS />
            <p>{about}</p>
            <Show when=move || method.get() == DisguiseMethod::Decoy>
                <div class="form wide">
                    <TextField label="Site the decoy names" bind=bind!(disguise.decoy) placeholder="www.google.com" hint="One the provider does not block." />
                    <NumberField label="Routers the decoy gets past" bind=bind!(disguise.ttl) />
                </div>
                <p class="note">
                    "The decoy should reach the filter and not the site. If nothing changes, raise the number; if sites stop loading, lower it."
                </p>
            </Show>
        </Panel>
    }
}
