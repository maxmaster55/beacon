//! Everything that happened, newest first.

use leptos::prelude::*;

use crate::ui::events::EventList;

#[component]
pub fn Activity() -> impl IntoView {
    view! {
        <div class="page" data-page="activity">
            <h1 class="enter">"Activity"</h1>
            <section class="panel enter" style="--i:1" aria-label="Activity">
                <EventList id="events" empty_id="events-empty" />
            </section>
        </div>
    }
}
