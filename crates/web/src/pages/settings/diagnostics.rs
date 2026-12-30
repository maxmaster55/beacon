//! Diagnostics: ping, trace and look up from the router itself, and the
//! programs Beacon depends on.

use beacon_proto::net::{ClientMsg, Probe};
use leptos::html;
use leptos::prelude::*;

use crate::store::store;
use crate::ui::sheet::read;
use crate::ui::Panel;

#[component]
pub fn Diagnostics() -> impl IntoView {
    let store = store();
    let target = NodeRef::<html::Input>::new();
    let run = move |probe: Probe| store.request(ClientMsg::Diagnose { probe, target: read(target) });
    view! {
        <Panel title="Diagnostics">
            <p>"Check a connection from the router itself. The output appears at the bottom of the page."</p>
            <div class="form">
                <label class="field">
                    <span class="field-label">"Name or address"</span>
                    <input node_ref=target id="diag-target" type="text" value="1.1.1.1" autocomplete="off" spellcheck="false" />
                </label>
            </div>
            <div class="actions">
                <button class="more" type="button" data-act="diagnose" data-probe="ping" on:click=move |_| run(Probe::Ping)>"Ping"</button>
                <button class="more" type="button" data-act="diagnose" data-probe="trace" on:click=move |_| run(Probe::Trace)>"Trace the route"</button>
                <button class="more" type="button" data-act="diagnose" data-probe="lookup" on:click=move |_| run(Probe::Lookup)>"Look up the name"</button>
            </div>
        </Panel>
        <Panel title="Programs Beacon uses">
            <p>"Beacon drives these programs. A missing one switches off what depends on it."</p>
            <div class="list">
                {move || {
                    store
                        .tools
                        .get()
                        .into_iter()
                        .map(|tool| {
                            view! {
                                <div class="item">
                                    <span class=if tool.found { "dot" } else { "dot off" }></span>
                                    <span class="grow">
                                        <b class="mono">{tool.name}</b>
                                        <span class="sub">{format!("For {}", tool.needed_for)}</span>
                                    </span>
                                    <span class=if tool.found { "tag" } else { "tag bad" }>
                                        {if tool.found { "Installed" } else { "Missing" }}
                                    </span>
                                </div>
                            }
                        })
                        .collect_view()
                }}
            </div>
        </Panel>
    }
}
