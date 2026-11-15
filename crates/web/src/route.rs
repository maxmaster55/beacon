//! Where the page is: the address bar's hash, as in `#device/aa:bb:..`.
//! Hash routes keep `beacond` a plain file server for the page.

use leptos::prelude::*;

const PAGES: [&str; 6] = ["overview", "devices", "device", "firewall", "settings", "activity"];

/// A page and what it is about: a device's hardware address, a settings section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub page: &'static str,
    pub arg: String,
}

impl Route {
    pub fn parse(hash: &str) -> Route {
        let hash = hash.trim_start_matches('#');
        let hash = js_sys::decode_uri_component(hash)
            .ok()
            .and_then(|s| s.as_string())
            .unwrap_or_else(|| hash.to_owned());
        let (name, arg) = hash.split_once('/').unwrap_or((&hash, ""));
        let page = PAGES.iter().copied().find(|p| *p == name).unwrap_or("overview");
        // A device page needs a device; settings open on their first section.
        match (page, arg) {
            ("device", "") => Route { page: "devices", arg: String::new() },
            ("settings", "") => Route { page: "settings", arg: "home".into() },
            (page, arg) => Route { page, arg: arg.to_owned() },
        }
    }

    /// The rail item to mark: some rail items are settings sections.
    pub fn section(&self) -> &str {
        match (self.page, self.arg.as_str()) {
            ("settings", arg @ ("internet" | "wifi" | "dns" | "vpn")) => arg,
            ("device", _) => "devices",
            ("activity", _) => "overview",
            (page, _) => page,
        }
    }
}

fn current() -> Route {
    Route::parse(&window().location().hash().unwrap_or_default())
}

/// The route as a signal, following the address bar. Call once.
pub fn track() -> RwSignal<Route> {
    let route = RwSignal::new(current());
    let handle = window_event_listener(leptos::ev::hashchange, move |_| {
        route.set(current());
    });
    on_cleanup(move || handle.remove());
    route
}

pub fn go(hash: &str) {
    let _ = window().location().set_hash(hash);
}
