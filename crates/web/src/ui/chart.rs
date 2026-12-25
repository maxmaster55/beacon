//! The history chart: weaver-charts drawn as SVG, grown in and morphed
//! between updates on the motion loop.

use std::cell::RefCell;
use std::rc::Rc;

use beacon_proto::net::HistoryPoint;
use beacon_proto::Range;
use leptos::prelude::*;
use weaver_charts::{AnimatedChart, Chart, Theme};

use crate::fmt;
use crate::motion;
use crate::store::store;

const X_LABELS: usize = 6;

/// A chart theme taken from the page's own colours, so it follows the theme.
fn theme() -> Theme {
    let style = document()
        .document_element()
        .and_then(|root| window().get_computed_style(&root).ok().flatten());
    let color = |name: &str, fallback: &str| {
        style
            .as_ref()
            .and_then(|s| s.get_property_value(name).ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| fallback.to_owned())
    };
    Theme {
        background: None,
        grid: color("--s2", "#d5e4e8"),
        axis: color("--s2", "#d5e4e8"),
        label: color("--mut", "#3f484b"),
        track: color("--s2", "#d5e4e8"),
        value: color("--ink", "#171c1e"),
        series: vec![color("--p", "#006879"), color("--mut", "#3f484b")],
        font: "Roboto Flex, system-ui, sans-serif".into(),
    }
}

/// What to chart.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Speed,
    Latency,
    Devices,
}

fn series(metric: Metric, points: &[HistoryPoint]) -> (Vec<(&'static str, Vec<f64>)>, &'static str) {
    let of = |f: fn(&HistoryPoint) -> f64| points.iter().map(f).collect::<Vec<f64>>();
    match metric {
        Metric::Latency => (vec![("Latency", of(|p| p.latency_ms.unwrap_or(0.0) as f64))], " ms"),
        Metric::Devices => (vec![("Devices online", of(|p| p.devices as f64))], ""),
        Metric::Speed => (
            vec![("Down", of(|p| p.down as f64)), ("Up", of(|p| p.up as f64))],
            " Mb/s",
        ),
    }
}

/// The chart's place on the page: drawn at the width it has, its labels
/// stay readable on a phone.
fn width() -> i32 {
    document()
        .get_element_by_id("hist-chart")
        .and_then(|chart| chart.parent_element())
        // The panel's own padding is not the chart's to use.
        .map_or(960, |panel| panel.client_width() - 40)
        .clamp(280, 1440)
}

/// The figures a chart is read for: where its line ends, its average and
/// its peak.
fn figures(values: &[f64]) -> Option<[(&'static str, f64); 3]> {
    let latest = *values.last()?;
    let average = values.iter().sum::<f64>() / values.len() as f64;
    let peak = values.iter().copied().fold(f64::MIN, f64::max);
    Some([("Latest", latest), ("Average", average), ("Peak", peak)])
}

struct Drawn {
    chart: AnimatedChart,
    /// What it was built for; a change means building it again.
    built_for: (Metric, Range, usize, i32),
}

#[component]
pub fn HistoryChart(#[prop(into)] metric: Signal<Metric>) -> impl IntoView {
    let store = store();
    let svg = RwSignal::new(String::new());
    let drawn: Rc<RefCell<Option<Drawn>>> = Rc::new(RefCell::new(None));
    let ticker = StoredValue::new(None::<u32>);
    let too_few = Memo::new(move |_| store.history.with(|p| p.len() < 2));

    // Draws frames until the chart has settled, then stops.
    let start = {
        let drawn = drawn.clone();
        move || {
            if ticker.get_value().is_some() {
                return;
            }
            let drawn = drawn.clone();
            let stop = move || {
                if let Some(Some(id)) = ticker.try_get_value() {
                    ticker.try_set_value(None);
                    motion::remove_ticker(id);
                }
            };
            let id = motion::add_ticker(move |dt| {
                let mut slot = drawn.borrow_mut();
                let Some(d) = slot.as_mut() else {
                    stop();
                    return false;
                };
                let moving = d.chart.advance(dt);
                // Gone with the page: nothing left to draw into.
                if svg.try_set(d.chart.chart().to_svg_with(&theme())).is_some() {
                    stop();
                    return false;
                }
                if !moving {
                    stop();
                }
                moving
            });
            ticker.set_value(Some(id));
        }
    };

    Effect::new({
        let drawn = drawn.clone();
        move |_| {
            // Redrawn in the new colours when the theme changes.
            store.theme.track();
            let metric = metric.get();
            let range = store.hist_range.get();
            store.history.with(|points| {
                if points.len() < 2 {
                    *drawn.borrow_mut() = None;
                    return;
                }
                let (lines, unit) = series(metric, points);
                let width = width();
                let key = (metric, range, points.len(), width);
                let mut slot = drawn.borrow_mut();
                match slot.as_mut() {
                    Some(d) if d.built_for == key => {
                        for (index, (_, values)) in lines.into_iter().enumerate() {
                            d.chart.set_series(index, values);
                        }
                    }
                    _ => {
                        // A few time labels along the bottom; the rest stay blank.
                        let count = points.len();
                        let shown = if width < 600 { X_LABELS / 2 } else { X_LABELS };
                        let step = (count / shown).max(1);
                        let labels: Vec<String> = points
                            .iter()
                            .enumerate()
                            .map(|(i, p)| match (i % step == step / 2, range) {
                                (false, _) => String::new(),
                                (true, Range::Week) => fmt::weekday(p.time).to_owned(),
                                (true, _) => fmt::clock(p.time),
                            })
                            .collect();
                        let mut chart = Chart::area()
                            .size(f64::from(width), if width < 600 { 200.0 } else { 240.0 })
                            .smooth(true)
                            .legend(lines.len() > 1)
                            .unit(unit)
                            .labels(labels);
                        for (name, values) in &lines {
                            chart = chart.series(*name, values.iter().copied());
                        }
                        *slot = Some(Drawn {
                            chart: AnimatedChart::grow_in(chart),
                            built_for: key,
                        });
                    }
                }
            });
            start();
        }
    });
    on_cleanup(move || {
        if let Some(Some(id)) = ticker.try_get_value() {
            motion::remove_ticker(id);
        }
    });

    let read = move || {
        store.history.with(|points| {
            let (lines, unit) = series(metric.get(), points);
            figures(&lines[0].1)
                .into_iter()
                .flatten()
                .map(|(name, value)| {
                    view! { <div><dt>{name}</dt><dd>{format!("{value:.0}")}<small>{unit.trim()}</small></dd></div> }
                })
                .collect_view()
        })
    };

    view! {
        <dl class="figures" id="hist-figures" hidden=move || too_few.get()>{read}</dl>
        <div class="chart" id="hist-chart" role="img" aria-label="History chart" hidden=move || too_few.get() inner_html=move || svg.get()></div>
        <p class="empty" id="hist-empty" hidden=move || !too_few.get()>
            "History builds up while Beacon runs. Check back in a few minutes."
        </p>
    }
}
