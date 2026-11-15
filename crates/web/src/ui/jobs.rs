//! The jobs panel: long operations as they run, with every line they print
//! one click away.

use beacon_proto::{Job, JobState};
use leptos::html;
use leptos::prelude::*;

use crate::store::store;

const SHOWN: usize = 3;

#[component]
pub fn JobsPanel() -> impl IntoView {
    let store = store();
    let shown = move || {
        store.jobs.with(|jobs| {
            let skip = jobs.len().saturating_sub(SHOWN);
            jobs.iter().skip(skip).map(|job| job.id).collect::<Vec<_>>()
        })
    };
    view! {
        <div class="jobs" id="jobs" aria-live="polite">
            <For each=shown key=|id| *id let:id>
                <JobCard id=id />
            </For>
        </div>
    }
}

#[component]
fn JobCard(id: u64) -> impl IntoView {
    let store = store();
    let job = Memo::new(move |_| store.jobs.with(|jobs| jobs.iter().find(|j| j.id == id).cloned()));
    let open = Memo::new(move |_| store.jobs_open.with(|open| open.contains(&id)));
    let state = move || job.with(|j| j.as_ref().map_or(JobState::Running, |j| j.state));
    let output = NodeRef::<html::Pre>::new();
    // Keep an open output scrolled to its newest line.
    Effect::new(move |_| {
        job.track();
        if let Some(pre) = output.get() {
            pre.set_scroll_top(pre.scroll_height());
        }
    });
    let lines = move |f: fn(&Job) -> String| move || job.with(|j| j.as_ref().map(f).unwrap_or_default());
    view! {
        <div class=move || {
            format!(
                "job {}",
                match state() {
                    JobState::Running => "running",
                    JobState::Done => "done",
                    JobState::Failed => "failed",
                },
            )
        }>
            <div class="job-head">
                <span class="live" aria-hidden="true"></span>
                <span class="job-title">{lines(|j| j.title.clone())}</span>
                <span>
                    {move || match state() {
                        JobState::Running => "Running",
                        JobState::Done => "Done",
                        JobState::Failed => "Failed",
                    }}
                </span>
            </div>
            <Show
                when=move || open.get()
                fallback=move || {
                    view! {
                        <div class="job-line">
                            {lines(|j| j.lines.last().cloned().unwrap_or_else(|| "Starting".into()))}
                        </div>
                    }
                }
            >
                <pre node_ref=output>{lines(|j| j.lines.join("\n"))}</pre>
            </Show>
            <div class="actions">
                <button
                    type="button"
                    on:click=move |_| {
                        store.jobs_open.update(|open| {
                            if let Some(at) = open.iter().position(|o| *o == id) {
                                open.remove(at);
                            } else {
                                open.push(id);
                            }
                        })
                    }
                >
                    {move || if open.get() { "Hide output" } else { "Show output" }}
                </button>
                // A failure stays until someone has seen it.
                <Show when=move || state() != JobState::Running>
                    <button type="button" on:click=move |_| store.dismiss_job(id)>"Dismiss"</button>
                </Show>
            </div>
        </div>
    }
}
