//! Fair sharing: SQM, so one big download does not make calls stutter.

use beacon_proto::net::WanMode;
use leptos::prelude::*;

use crate::bind;
use crate::store::store;
use crate::ui::{NumberField, Panel, SpeedField, Toggle};

/// Kbit/s as Mb/s, with no more decimals than say something: "17.85", "20".
fn mbit(kbit: u64) -> String {
    ((kbit as f64 / 10.0).round() / 100.0).to_string()
}

#[component]
pub fn Sharing() -> impl IntoView {
    let draft = store().draft;
    let shared = Memo::new(move |_| draft.with(|d| d.wan.mode == WanMode::Shared));
    let held = Memo::new(move |_| draft.with(|d| (d.line_share(), d.line_kbit())));
    let cost = move || {
        if shared.get() {
            "Costs about a seventh of the line's top speed. What devices at home send each other is not slowed."
        } else {
            "Costs a few percent of top speed."
        }
    };
    let speeds = move || {
        let (share, (down, up)) = held.get();
        let now = if down > 0 && up > 0 {
            format!(", {} down and {} up", mbit(down), mbit(up))
        } else {
            String::new()
        };
        format!("Beacon holds the internet to {share}% of these{now}, so that the queue forms here and not in the modem.")
    };
    view! {
        <Panel title="Fair sharing">
            <p>
                "When the line is full, one big download can make everything else stutter. With your line's real speeds, Beacon queues traffic itself and shares it fairly, so calls and games stay smooth."
            </p>
            <div>
                <Toggle title="Fair sharing" about=Signal::derive(move || cost().to_owned()) bind=bind!(qos.enabled) />
            </div>
            <div class="form wide">
                <SpeedField label="Download speed, Mb/s" bind=bind!(qos.down_mbit) />
                <SpeedField label="Upload speed, Mb/s" bind=bind!(qos.up_mbit) />
            </div>
            <p class="note">
                "Use what a speed test measures while nothing else uses the line, not what the contract says. Decimals matter on a slow line: 2.8 is not 3."
            </p>
            <Show when=move || shared.get()>
                <p class="note" id="sharing-held">
                    {speeds}
                    " The rest is room for what a DSL line adds to each packet, which differs from line to line. If ping still climbs while the line is full, enter lower speeds. If it stays low, try higher ones."
                </p>
                <p class="note">
                    "Each device gets the same share, however many connections it has open. IPv6 that the modem hands out itself goes past this: switch it off on the modem."
                </p>
            </Show>
        </Panel>
        <Panel title="Each device's speed">
            <p>
                "A limit for every device that has none of its own, so no one device can take the whole line. It holds whether fair sharing is on or not. Set a device's own limit, or none, on its page."
            </p>
            <div class="form wide">
                <NumberField label="Limit for each device, Mb/s" bind=bind!(qos.default_limit_mbit) hint="0 for no limit." />
            </div>
        </Panel>
    }
}
