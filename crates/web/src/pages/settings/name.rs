//! Name on the internet: a dynamic name that follows the home address.

use leptos::prelude::*;

use crate::bind;
use crate::ui::{Panel, TextField, Toggle};

#[component]
pub fn Name() -> impl IntoView {
    view! {
        <Panel title="Name on the internet">
            <p>
                "Home connections change address. A dynamic name follows it, so the VPN and your forwards keep working. Sign up with a provider such as DuckDNS and paste its update address here."
            </p>
            <div>
                <Toggle
                    title="Keep a name pointing here"
                    about="Beacon tells the provider whenever the address changes."
                    bind=bind!(ddns.enabled)
                />
            </div>
            <div class="form">
                <TextField label="Name" bind=bind!(ddns.hostname) placeholder="myhome.duckdns.org" />
                <TextField
                    label="Update address"
                    bind=bind!(ddns.url)
                    placeholder="https://www.duckdns.org/update?domains=myhome&token=…&ip={ip}"
                />
            </div>
            <p class="note">"Write {ip} where the address belongs. The update address holds your token: treat it like a password."</p>
        </Panel>
    }
}
