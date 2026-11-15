//! Wi-Fi: the access point on this machine's card, and a guest network.

use beacon_proto::net::{Band, Config, Medium};
use leptos::prelude::*;

use crate::bind;
use crate::fmt;
use crate::store::store;
use crate::ui::{pairs, Panel, SelectField, TextField, Toggle};

/// The other band has other channels and widths: move to its usual ones,
/// so a change of band is valid as it stands.
fn fit_band(config: &mut Config) {
    let (channel, width) = match config.wifi.band {
        Band::G2 => (6, 20),
        Band::G5 => (36, 80),
    };
    config.wifi.channel = channel;
    config.wifi.width = width;
}

#[component]
pub fn Wifi() -> impl IntoView {
    let store = store();
    let band = bind!(wifi.band).memo();
    let cards = Memo::new(move |_| {
        store.snap.with(|s| s.links.iter().filter(|l| l.wireless).map(|l| (l.name.clone(), l.name.clone())).collect::<Vec<_>>())
    });
    let card_choices = Signal::derive(move || {
        let mut choices = vec![(String::new(), "Not chosen".to_owned())];
        choices.extend(cards.get());
        choices
    });
    let channels = Signal::derive(move || match band.get() {
        Band::G2 => (1..=13u16).map(|c| (c.to_string(), c.to_string())).collect(),
        Band::G5 => [36u16, 40, 44, 48, 149, 153, 157, 161].iter().map(|c| (c.to_string(), c.to_string())).collect(),
    });
    let widths = Signal::derive(move || match band.get() {
        Band::G2 => pairs(&[("20", "20 MHz"), ("40", "40 MHz")]),
        Band::G5 => pairs(&[("20", "20 MHz"), ("40", "40 MHz"), ("80", "80 MHz")]),
    });
    let clients = move || {
        let n = store.snap.with(|s| s.devices.iter().filter(|d| d.online && matches!(d.medium, Medium::Wifi2 | Medium::Wifi5)).count());
        fmt::plural(n, "client")
    };
    view! {
        <Panel title="Wi-Fi" tag=clients>
            <Show when=move || cards.with(Vec::is_empty)>
                <p class="note">"This machine has no wireless card that Beacon can see. Wi-Fi needs one that can act as an access point."</p>
            </Show>
            <div>
                <Toggle title="Wi-Fi" about="Run an access point on this machine's wireless card." bind=bind!(wifi.enabled) />
            </div>
            <div class="form wide">
                <SelectField label="Wireless card" bind=bind!(wifi.iface) options=card_choices />
                <TextField label="Network name" bind=bind!(wifi.ssid) />
                <TextField label="Password" bind=bind!(wifi.password) secret=true />
            </div>
            <div class="form wide">
                <SelectField
                    label="Security"
                    bind=bind!(wifi.security)
                    options=pairs(&[("mixed", "WPA3, with WPA2 for older devices"), ("wpa3", "WPA3 only"), ("wpa2", "WPA2")])
                />
                <TextField label="Country (two letters)" bind=bind!(wifi.country) placeholder="DE" max=2 />
            </div>
            <div class="form wide">
                <SelectField
                    label="Band"
                    bind=bind!(wifi.band)
                    options=pairs(&[("g5", "5 GHz (faster)"), ("g2", "2.4 GHz (reaches further)")])
                    then=fit_band
                />
                <SelectField label="Channel" bind=bind!(wifi.channel) options=channels />
                <SelectField label="Width" bind=bind!(wifi.width) options=widths />
            </div>
            <div>
                <Toggle title="Hide the network name" about="Devices must type the name to join." bind=bind!(wifi.hidden) />
            </div>
        </Panel>
        <Panel title="Guest Wi-Fi">
            <div>
                <Toggle
                    title="Guest network"
                    about="A second name whose devices reach the internet only, and not each other."
                    bind=bind!(wifi.guest.enabled)
                />
            </div>
            <div class="form wide">
                <TextField label="Network name" bind=bind!(wifi.guest.ssid) />
                <TextField label="Password" bind=bind!(wifi.guest.password) secret=true />
                <TextField label="Router address for guests" bind=bind!(wifi.guest.address) />
            </div>
        </Panel>
    }
}
