//! Data budget: the provider's allowance, how this period is going, and the
//! provider's own figure when it differs from Beacon's count.

use beacon_proto::net::{Budget as BudgetConfig, BudgetAction, BudgetState, BudgetStatus, ClientMsg, Reading};
use leptos::html;
use leptos::prelude::*;

use crate::bind;
use crate::fmt;
use crate::motion::Spring;
use crate::pages::devices::ago;
use crate::store::store;
use crate::ui::sheet::read;
use crate::ui::{Choice, NumberField, Panel, Toggle};

#[component]
pub fn Budget() -> impl IntoView {
    view! {
        <Panel title="Data budget">
            <p>
                "If your provider gives you a set amount of data each month, Beacon counts what the whole line uses and warns you before it runs out."
            </p>
            <div>
                <Toggle title="Data budget" about="Counts everything: devices, the router itself and the VPN." bind=bind!(budget.enabled) />
            </div>
            <div class="form wide">
                <NumberField label="Allowance per month, GB" bind=bind!(budget.allowance_gb) />
                <NumberField label="Day of the month it renews" bind=bind!(budget.reset_day) />
                <NumberField label="Warn when this much is used, %" bind=bind!(budget.warn_percent) />
            </div>
            <div>
                <Toggle
                    title="Warn about a heavy day"
                    about="When one day uses more than its share of what is left."
                    bind=bind!(budget.pace)
                />
            </div>
        </Panel>
        <RunsLow />
        <Show when=move || store().snap.with(|s| s.budget.is_some())>
            <Period />
            <Provider />
        </Show>
    }
}

/// What a budget's state is called on its tag.
pub fn state_word(state: BudgetState) -> &'static str {
    match state {
        BudgetState::Fine => "On track",
        BudgetState::Warn => "Running low",
        BudgetState::Pace => "Heavy day",
        BudgetState::Spent => "Used up",
    }
}

/// The budget as last reported; all zeros while it is off.
pub fn status() -> Memo<BudgetStatus> {
    Memo::new(|_| store().snap.with(|s| s.budget.clone().unwrap_or_default()))
}

/// The share of the allowance used, as a spring for a meter.
pub fn used_share(status: Memo<BudgetStatus>) -> Spring {
    Spring::follow(0.0, "default", move || status.with(|b| fmt::fraction(b.used, b.allowance)))
}

/// Whole days from now until a moment, rounded up: "9 days".
pub fn days_until(then: u64) -> String {
    let now = (js_sys::Date::now() / 1000.0) as u64;
    fmt::plural(then.saturating_sub(now).div_ceil(86_400) as usize, "day")
}

#[component]
fn Period() -> impl IntoView {
    let store = store();
    let status = status();
    let share = used_share(status);
    let left = move || status.with(|b| fmt::size(b.allowance.saturating_sub(b.used)));
    let source = move || {
        status.with(|b| match &b.reading {
            Some(reading) => format!("Your provider, {}", ago(reading.taken_at)),
            None => "Beacon's own count".to_owned(),
        })
    };
    // The line carries more than the devices: the router's own updates and
    // lists, its containers, and whatever it carries for the VPN.
    let router = move || {
        store.snap.with(|s| {
            let devices: u64 = s.devices.iter().map(|d| d.period.total()).sum();
            fmt::size((s.internet.period_down + s.internet.period_up).saturating_sub(devices))
        })
    };
    view! {
        <Panel title="This period" tag=move || state_word(status.with(|b| b.state))>
            <div class="meter" id="budget-bar">
                <div class="meter-fill" style:transform=move || format!("scaleX({:.4})", share.get().clamp(0.0, 1.0))></div>
            </div>
            <dl class="facts" id="budget-facts">
                <dt>"Used"</dt>
                <dd>{move || status.with(|b| format!("{} of {} GB", fmt::gb(b.used), fmt::gb(b.allowance)))}</dd>
                <dt>"Left"</dt>
                <dd>{left}</dd>
                <dt>"Renews"</dt>
                <dd>{move || status.with(|b| format!("{}, in {}", fmt::day(b.renews), days_until(b.renews)))}</dd>
                <dt>"Today"</dt>
                <dd>{move || status.with(|b| fmt::size(b.today_used))}</dd>
                <dt>"Today's share"</dt>
                <dd>{move || status.with(|b| fmt::size(b.today_share))}</dd>
                <dt>"Figure from"</dt>
                <dd>{source}</dd>
                <dt>"The router itself, apps and VPN"</dt>
                <dd>{router}</dd>
            </dl>
        </Panel>
    }
}

/// What happens, besides the alerts, when the allowance runs low.
#[component]
fn RunsLow() -> impl IntoView {
    let store = store();
    let action = bind!(budget.action).memo();
    let holding = move || store.snap.with(|s| s.budget.as_ref().is_some_and(|b| b.holding));
    let tag = move || match store.snap.with(|s| s.budget.as_ref().map(|b| b.holding)) {
        None => "Budget off",
        Some(true) => "Holding back",
        Some(false) => "Full speed",
    };
    view! {
        <Panel title="When it runs low" tag=tag>
            <p>
                "Once the allowance is used up, or a day has used its share (with the heavy-day warning on), Beacon can do more than warn. It lifts again at midnight, or when the period renews."
            </p>
            <Choice
                label="When it runs low"
                bind=bind!(budget.action)
                options=&[("alert", "Only warn"), ("slow", "Slow devices down"), ("block", "Cut chosen devices off")]
                ask=block_only_chosen
            />
            <Show when=move || action.get() == BudgetAction::Slow>
                <Choice
                    label="Which devices"
                    bind=bind!(budget.everyone)
                    options=&[("false", "Those chosen on their page"), ("true", "Every device but those with no limit")]
                />
                <div class="form wide">
                    <NumberField label="Speed for each, Mb/s" bind=bind!(budget.slow_mbit) />
                </div>
            </Show>
            <Show when=move || action.get() == BudgetAction::Block>
                <p class="note">"Only devices chosen on their page are cut off; never every device. Home and the router stay reachable."</p>
            </Show>
            <Show when=holding>
                <div class="actions">
                    <button class="primary small" type="button" data-act="budget-release" on:click=move |_| store.request(ClientMsg::ReleaseBudget)>
                        "Full speed until midnight"
                    </button>
                </div>
            </Show>
        </Panel>
    }
}

/// Cutting off is only ever for chosen devices: choosing it sets that too,
/// so the draft stays valid whatever slowing was set to.
fn block_only_chosen(action: &str) -> bool {
    if action != "block" {
        return false;
    }
    store().edit(|config| {
        config.budget.action = BudgetAction::Block;
        config.budget.everyone = false;
    });
    true
}

#[component]
fn Provider() -> impl IntoView {
    let store = store();
    let remaining = NodeRef::<html::Input>::new();
    let total = NodeRef::<html::Input>::new();
    let renews = NodeRef::<html::Input>::new();
    let use_figure = move |_| {
        let most = f64::from(BudgetConfig::MAX_GB);
        let gb = |input| {
            let gb = read(input).replace(',', ".").parse::<f64>().ok()?;
            (0.0..=most).contains(&gb).then_some(gb)
        };
        let (Some(left), Some(all)) = (gb(remaining), gb(total)) else {
            store.say("Enter what is left and the allowance in GB, up to 100,000.");
            return;
        };
        let bytes = |gb: f64| (gb * fmt::GB) as u64;
        store.request(ClientMsg::SetReading {
            reading: Reading {
                remaining: bytes(left),
                total: bytes(all),
                renews_on: read(renews),
                // The router's clock decides when it was given.
                taken_at: 0,
            },
        });
    };
    let held = move || store.snap.with(|s| s.budget.as_ref().is_some_and(|b| b.reading.is_some()));
    view! {
        <Panel title="What your provider says">
            <p>
                "Your provider counts on its own, also while Beacon is off. Enter what its app or account page says, and Beacon goes by that until the period ends."
            </p>
            <div class="form wide">
                <label class="field">
                    <span class="field-label">"Left, GB"</span>
                    <input node_ref=remaining id="reading-remaining" type="text" inputmode="decimal" autocomplete="off" />
                </label>
                <label class="field">
                    <span class="field-label">"Allowance, GB"</span>
                    <input node_ref=total id="reading-total" type="text" inputmode="decimal" autocomplete="off" />
                </label>
                <label class="field">
                    <span class="field-label">"Renews on, if it says"</span>
                    <input node_ref=renews id="reading-renews" type="date" />
                </label>
            </div>
            <div class="actions">
                <button class="primary small" type="button" data-act="reading-use" on:click=use_figure>
                    "Use this figure"
                </button>
                <Show when=held>
                    <button class="more" type="button" data-act="reading-forget" on:click=move |_| store.request(ClientMsg::ClearReading)>
                        "Forget it"
                    </button>
                </Show>
            </div>
        </Panel>
    }
}
