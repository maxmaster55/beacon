//! Everything that happened, newest first.

use leptos::prelude::*;

use crate::ui::events::EventList;
use crate::ui::Icon;

#[component]
pub fn Activity() -> impl IntoView {
    view! {
        <div class="page" data-page="activity">
            <a class="back" href="#overview"><Icon name="arrow-left" />"Overview"</a>
            <h1 class="enter">"Activity"</h1>
            <section class="panel enter" style="--i:1" aria-label="Activity">
                <EventList id="events" empty_id="events-empty" />
            </section>
        </div>
    }
}
