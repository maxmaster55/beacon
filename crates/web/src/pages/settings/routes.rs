//! Routes: other networks at home, behind another router.

use beacon_proto::net::Route;
use leptos::html;
use leptos::prelude::*;

use crate::store::store;
use crate::ui::sheet::{read, SheetText};
use crate::ui::{Empty, Icon, Panel, Switch};

#[component]
pub fn Routes() -> impl IntoView {
    let store = store();
    let ids = move || store.draft.with(|d| d.routes.iter().map(|r| r.id).collect::<Vec<_>>());
    let add = move |_| {
        let (dest, via) = (NodeRef::<html::Input>::new(), NodeRef::<html::Input>::new());
        store.sheet.ask(
            "Add a route",
            "Add",
            false,
            move || {
                view! {
                    <div class="form">
                        <SheetText label="Network" id="route-dest" node_ref=dest placeholder="10.20.0.0/16" required=true />
                        <SheetText label="Through" id="route-via" node_ref=via placeholder="192.168.1.2" required=true />
                    </div>
                }
            },
            move || {
                let route = Route {
                    id: store.draft.with_untracked(|d| d.next_id()),
                    dest: read(dest),
                    via: read(via),
                    enabled: true,
                };
                store.edit(|d| d.routes.push(route));
            },
        );
    };
    view! {
        <Panel title="Routes">
            <p>"Only needed when another router at home leads to a network of its own. Most homes have none."</p>
            <div class="list">
                <For each=ids key=|id| *id let:id>
                    {
                        let route = Memo::new(move |_| store.draft.with(|d| d.routes.iter().find(|r| r.id == id).cloned().unwrap_or_default()));
                        view! {
                            <div class="item">
                                <span class="grow">
                                    <b class="mono">{move || route.with(|r| r.dest.clone())}</b>
                                    <span class="sub">{move || route.with(|r| format!("through {}", r.via))}</span>
                                </span>
                                <span class="end">
                                <button
                                    class="more danger"
                                    type="button"
                                    data-act="remove-route"
                                    on:click=move |_| store.edit(|d| d.routes.retain(|r| r.id != id))
                                >
                                    "Remove"
                                </button>
                                <Switch
                                    label=move || format!("Route to {}", route.with(|r| r.dest.clone()))
                                    on=Signal::derive(move || route.with(|r| r.enabled))
                                    toggle=Callback::new(move |()| {
                                        store.edit(|d| {
                                            if let Some(r) = d.routes.iter_mut().find(|r| r.id == id) {
                                                r.enabled = !r.enabled;
                                            }
                                        })
                                    })
                                />
                                </span>
                            </div>
                        }
                    }
                </For>
            </div>
            <Show when=move || ids().is_empty()>
                <Empty text="No routes." />
            </Show>
            <div class="actions">
                <button class="primary small" type="button" data-act="add-route" on:click=add>
                    <Icon name="plus" />
                    "Add a route"
                </button>
            </div>
        </Panel>
    }
}
