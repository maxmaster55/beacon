//! Talking to `beacond`: plain HTTP for logging in, and one WebSocket for
//! everything else.

use std::cell::RefCell;

use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{MessageEvent, Request, RequestInit, Response, WebSocket};

/// One request: the status and the reply parsed as JSON. `Err` when the
/// server could not be reached at all.
pub async fn api(method: &str, path: &str, body: Option<Value>) -> Result<(u16, Value), ()> {
    let init = RequestInit::new();
    init.set_method(method);
    if let Some(body) = &body {
        init.set_body(&JsValue::from_str(&body.to_string()));
    }
    let request = Request::new_with_str_and_init(path, &init).map_err(drop)?;
    if body.is_some() {
        request
            .headers()
            .set("Content-Type", "application/json")
            .map_err(drop)?;
    }
    let response: Response = JsFuture::from(window().fetch_with_request(&request))
        .await
        .map_err(drop)?
        .unchecked_into();
    let text = JsFuture::from(response.text().map_err(drop)?)
        .await
        .map_err(drop)?;
    let parsed = serde_json::from_str(&text.as_string().unwrap_or_default()).unwrap_or(Value::Null);
    Ok((response.status(), parsed))
}

struct Socket {
    ws: WebSocket,
    _handlers: [Closure<dyn FnMut(web_sys::Event)>; 3],
}

thread_local! {
    static SOCKET: RefCell<Option<Socket>> = const { RefCell::new(None) };
}

/// Opens the socket at `/ws` on the page's own host, replacing any other.
/// False if it could not even be created.
pub fn open(
    on_open: impl Fn() + 'static,
    on_text: impl Fn(String) + 'static,
    on_close: impl Fn() + 'static,
) -> bool {
    let location = window().location();
    let scheme = if location.protocol().as_deref() == Ok("https:") {
        "wss"
    } else {
        "ws"
    };
    let url = format!("{scheme}://{}/ws", location.host().unwrap_or_default());
    let Ok(ws) = WebSocket::new(&url) else {
        return false;
    };
    let open = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| on_open());
    let message = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
        if let Some(text) = e.unchecked_into::<MessageEvent>().data().as_string() {
            on_text(text);
        }
    });
    let close = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| on_close());
    ws.set_onopen(Some(open.as_ref().unchecked_ref()));
    ws.set_onmessage(Some(message.as_ref().unchecked_ref()));
    ws.set_onclose(Some(close.as_ref().unchecked_ref()));
    let old = SOCKET.with(|slot| {
        slot.borrow_mut().replace(Socket {
            ws,
            _handlers: [open, message, close],
        })
    });
    if let Some(old) = old {
        // Its close must not set off another reconnect.
        old.ws.set_onclose(None);
        let _ = old.ws.close();
    }
    true
}

/// Sends text. False when the socket is not open.
pub fn send(text: &str) -> bool {
    SOCKET.with(|slot| {
        slot.borrow().as_ref().is_some_and(|socket| {
            socket.ws.ready_state() == WebSocket::OPEN && socket.ws.send_with_str(text).is_ok()
        })
    })
}

pub fn close() {
    SOCKET.with(|slot| {
        if let Some(socket) = slot.borrow().as_ref() {
            let _ = socket.ws.close();
        }
    });
}
