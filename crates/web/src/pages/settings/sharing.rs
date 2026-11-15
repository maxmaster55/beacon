//! Fair sharing: SQM, so one big download does not make calls stutter.

use leptos::prelude::*;

use crate::bind;
use crate::ui::{NumberField, Panel, Toggle};

#[component]
pub fn Sharing() -> impl IntoView {
    view! {
        <Panel title="Fair sharing">
            <p>
                "When the line is full, one big download can make everything else stutter. With your line's real speeds, Beacon queues traffic itself and shares it fairly, so calls and games stay smooth."
            </p>
            <div>
                <Toggle title="Fair sharing" about="Costs a few percent of top speed." bind=bind!(qos.enabled) />
            </div>
            <div class="form wide">
                <NumberField label="Download speed of your line, Mb/s" bind=bind!(qos.down_mbit) />
                <NumberField label="Upload speed, Mb/s" bind=bind!(qos.up_mbit) />
            </div>
            <p class="note">"Use what a speed test measures, not what the contract says."</p>
        </Panel>
    }
}
