//! Alerts: where Beacon pushes news, through ntfy or a webhook.

use beacon_proto::net::ClientMsg;
use leptos::html;
use leptos::prelude::*;

use crate::store::store;
use crate::ui::sheet::read;
use crate::ui::Panel;

#[component]
pub fn Alerts() -> impl IntoView {
    let store = store();
    let url = NodeRef::<html::Input>::new();
    view! {
        <Panel title="Alerts">
            <p>
                "Beacon can push alerts to your phone through "
                <a href="https://ntfy.sh" target="_blank" rel="noopener">"ntfy"</a>
                " or any webhook: the internet going down, a device you have not seen before."
            </p>
            <div class="form">
                <label class="field">
                    <span class="field-label">"Address"</span>
                    <input
                        node_ref=url
                        id="notify-url"
                        type="url"
                        prop:value=move || store.notify_url.get()
                        placeholder="https://ntfy.sh/your-topic"
                        autocomplete="off"
                    />
                </label>
            </div>
            <div class="actions">
                <button class="primary small" type="button" data-act="notify-save" on:click=move |_| store.request(ClientMsg::SetNotify { url: read(url) })>
                    "Save"
                </button>
                <button class="more" type="button" data-act="notify-test" on:click=move |_| store.request(ClientMsg::TestNotify)>
                    "Send a test"
                </button>
            </div>
        </Panel>
    }
}
