//! Beacon's frontend: Leptos components compiled to WebAssembly. It talks
//! to `beacond` over a WebSocket and keeps the page in step with it.
//!
//! - `store`: the state, as signals, and what changes it.
//! - `shell`: the login gate and the navigation rail.
//! - `pages`: one module per page; settings have one per section.
//! - `ui`: the parts pages are built from: controls bound to the draft,
//!   panels, the sheet, the toast, the apply bar, the jobs panel.
//! - `motion`: springs as signals, on one frame loop.
//! - `mascot`: Material Mascot, live on the overview and still in lists.

pub mod fmt;
pub mod mascot;
pub mod motion;
pub mod net;
pub mod pages;
pub mod route;
pub mod session;
pub mod shell;
pub mod store;
pub mod theme;
pub mod ui;

use beacon_proto::net::ClientMsg;
use leptos::prelude::*;
use wasm_bindgen::prelude::*;

use crate::pages::activity::Activity;
use crate::pages::device::DevicePage;
use crate::pages::devices::Devices;
use crate::pages::firewall::Firewall;
use crate::pages::overview::Overview;
use crate::pages::settings::Settings;
use crate::shell::{Gate, Rail};
use crate::store::{Phase, Store};
use crate::ui::apply_bar::ApplyBar;
use crate::ui::jobs::JobsPanel;
use crate::ui::palette::Palette;
use crate::ui::sheet::SheetHost;
use crate::ui::toast::ToastHost;
use crate::ui::Icon;

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let route = route::track();
    let theme = theme::track();
    let store = Store::install(route, theme);

    // The page's own "loading" mark goes once the app is here.
    if let Some(boot) = document().get_element_by_id("boot") {
        boot.remove();
    }

    // What moving to a page means beyond showing it.
    Effect::new(move |previous: Option<route::Route>| {
        let now = route.get();
        if previous.as_ref().is_some_and(|p| p.page != now.page) {
            window().scroll_to_with_x_and_y(0.0, 0.0);
        }
        if now.page == "overview" {
            store.refresh_history(true);
        }
        now
    });

    // Opening a new device's page counts as having seen it, also when the
    // page was opened by a link and the device only arrives later.
    let unseen = Memo::new(move |_| {
        let now = route.get();
        let new = |mac: &str| store.snap.with(|s| s.devices.iter().any(|d| d.mac == mac && d.is_new));
        (now.page == "device" && new(&now.arg)).then_some(now.arg)
    });
    Effect::new(move |_| {
        if let Some(mac) = unseen.get() {
            let _ = store.send(&ClientMsg::SeenDevice { mac });
        }
    });

    session::boot(store);

    let page = Memo::new(move |_| route.with(|r| r.page));
    let arg = Signal::derive(move || route.with(|r| r.arg.clone()));
    view! {
        <Gate />
        <div class="shell" id="shell" class:entered=move || store.entered.get() hidden=move || store.phase.get() != Phase::App>
            <Rail />
            <main id="main">
                // The overview says so in its headline.
                <Show when=move || store.ever_online.get() && store.away.get() && page.get() != "overview">
                    <div class="notice" id="offline" role="status">
                        <Icon name="triangle-alert" />
                        <span>"Can't reach the router, so these figures are old. Trying again."</span>
                    </div>
                </Show>
                {move || match page.get() {
                    "devices" => view! { <Devices /> }.into_any(),
                    "device" => view! { <DevicePage mac=arg /> }.into_any(),
                    "firewall" => view! { <Firewall /> }.into_any(),
                    "settings" => view! { <Settings section=arg /> }.into_any(),
                    "activity" => view! { <Activity /> }.into_any(),
                    _ => view! { <Overview /> }.into_any(),
                }}
                <div class="dock">
                    <ToastHost toast=store.toast />
                    <JobsPanel />
                    <ApplyBar />
                </div>
            </main>
        </div>
        <SheetHost sheet=store.sheet />
        <Palette />
    }
}
