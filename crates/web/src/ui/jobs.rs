//! The jobs panel: long operations as they run, with every line they print
//! one click away.

use beacon_proto::{Job, JobState};
use leptos::html;
use leptos::prelude::*;

use crate::fmt;
use crate::store::store;

/// How many cards show at once; the rest are counted in one line. On a phone
/// more than one would cover the page.
const SHOWN: usize = 3;
const SHOWN_PHONE: usize = 1;

#[component]
pub fn JobsPanel() -> impl IntoView {
    let store = store();
    let phone = window().match_media("(max-width:700px)").ok().flatten();
    let phone = StoredValue::new_local(phone);
    // Whether the person asked to see them all.
    let all = RwSignal::new(false);
    let shown = Memo::new(move |_| {
        let small = phone.with_value(|query| query.as_ref().is_some_and(|q| q.matches()));
        let most = match (all.get(), small) {
            (true, _) => usize::MAX,
            (false, true) => SHOWN_PHONE,
            (false, false) => SHOWN,
        };
        let hidden = store.jobs_hidden.get();
        store.jobs.with(|jobs| {
            let open: Vec<u64> = jobs.iter().map(|job| job.id).filter(|id| !hidden.contains(id)).collect();
            open[open.len().saturating_sub(most)..].to_vec()
        })
    });
    let more = Memo::new(move |_| store.jobs.with(Vec::len) - shown.with(Vec::len));
    let running = move || store.jobs.with(|jobs| jobs.iter().filter(|j| j.state == JobState::Running).count());
    Effect::new(move |_| {
        if store.jobs.with(Vec::is_empty) {
            all.set(false);
        }
    });
    // Said aloud when a job starts or ends, not at every line it prints.
    let news = Memo::new(move |_| {
        store.jobs.with(|jobs| jobs.last().map(|job| format!("{}: {}", job.title, state_word(job.state))).unwrap_or_default())
    });
    view! {
        <p class="sr" role="status">{move || news.get()}</p>
        <div class="jobs" id="jobs">
            <For each=move || shown.get() key=|id| *id let:id>
                <JobCard id=id />
            </For>
            <Show when=move || more.get() != 0>
                <button
                    class="jobs-more"
                    type="button"
                    data-act="show-jobs"
                    on:click=move |_| {
                        store.jobs_hidden.set(Vec::new());
                        all.set(true);
                    }
                >
                    <span class="live" aria-hidden="true"></span>
                    {move || match (more.get(), shown.with(Vec::is_empty)) {
                        (n, true) if running() == n => format!("{} running", fmt::plural(n, "job")),
                        (n, true) => fmt::plural(n, "job"),
                        (n, false) => format!("{n} more"),
                    }}
                </button>
            </Show>
        </div>
    }
}

fn state_word(state: JobState) -> &'static str {
    match state {
        JobState::Running => "Running",
        JobState::Done => "Done",
        JobState::Failed => "Failed",
    }
}

#[component]
fn JobCard(id: u64) -> impl IntoView {
    let store = store();
    let job = Memo::new(move |_| store.jobs.with(|jobs| jobs.iter().find(|j| j.id == id).cloned()));
    let open = Memo::new(move |_| store.jobs_open.with(|open| open.contains(&id)));
    let state = move || job.with(|j| j.as_ref().map_or(JobState::Running, |j| j.state));
    let silent = Memo::new(move |_| job.with(|j| j.as_ref().is_none_or(|j| j.lines.is_empty())));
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
                <span class="job-state">
                    {move || state_word(state())}
                </span>
            </div>
            <Show
                when=move || open.get()
                fallback=move || {
                    let line = lines(|j| match (j.lines.last(), j.state) {
                        (Some(line), _) => line.clone(),
                        (None, JobState::Running) => "Starting".into(),
                        (None, _) => String::new(),
                    });
                    view! { <div class="job-line">{line}</div> }
                }
            >
                <pre node_ref=output>{lines(|j| j.lines.join("\n"))}</pre>
            </Show>
            <div class="actions">
                <button
                    type="button"
                    hidden=move || silent.get()
                    on:click=move |_| {
                        store.jobs_open.update(|open| {
                            if let Some(at) = open.iter().position(|o| *o == id) {
                                open.remove(at);
                            } else {
                                open.push(id);
                            }
                        });
                        if !open.get_untracked() {
                            store.leave_soon(id);
                        }
                    }
                >
                    {move || if open.get() { "Hide output" } else { "Show output" }}
                </button>
                // A failure stays until someone has seen it. One that still
                // runs goes out of sight, and shows again if it fails.
                <button
                    type="button"
                    on:click=move |_| {
                        if state() == JobState::Running {
                            store.hide_job(id);
                        } else {
                            store.dismiss_job(id);
                        }
                    }
                >
                    {move || if state() == JobState::Running { "Hide" } else { "Dismiss" }}
                </button>
            </div>
        </div>
    }
}
