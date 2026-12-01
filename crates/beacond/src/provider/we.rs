//! WE (Telecom Egypt): logs in to the my.te.eg account page and reads what
//! is left of the line's allowance.
//!
//! The JSON API is the one the site itself uses. It is unofficial and
//! undocumented, so it can change without notice. As the site's own code
//! does it:
//!
//! - Every request is a POST to [`BASE`] with a fixed set of headers, signed.
//!   The client picks a device id (any 64 hex digits) and an init time (Unix
//!   milliseconds, sent as `x-init-time`). A signing key is derived from a
//!   seed as HMAC-SHA512(seed[..24], seed), and a signature is the hex of
//!   HMAC-SHA512(key, text). The "white" key's seed is device id + init time;
//!   after login a second key's seed is the session token + init time. For
//!   each key the request carries `<prefix>HeaderSign` over the canonical
//!   JSON of the signed headers (plus `x-init-time`) and `<prefix>BodySign`
//!   over the canonical JSON of the body, which must be exactly the bytes
//!   sent. The prefix is `whiteReq` for the white key and `req` for the other.
//! - The session lives in cookies, kept by the agent across its calls.
//! - Before logging in, TE's captcha service (its address and merchant come
//!   from `querySysParams`) is asked for a token for the number. It sometimes
//!   demands an image captcha (`requireInteraction`), which nobody is there
//!   to solve: that is "try later".
//! - `userAuthenticate` takes the token and returns the session token, then
//!   `getSubscribedOfferings` names the plan and `queryFreeUnit` returns its
//!   allowances.
//!
//! What WE says in its replies is never repeated in Beacon's messages: it
//! may name the customer.

use std::time::Duration;

use beacon_proto::net::Reading;
use chrono::{Local, TimeZone};
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use serde_json::{json, Value};
use sha2::Sha512;

use super::{hex, Failure};

const BASE: &str = "https://my.te.eg/echannel/service/besapp/base/rest/busiservice";
const TIMEOUT: Duration = Duration::from_secs(60);
/// A reply larger than this is not one of WE's.
const REPLY_LIMIT: u64 = 1 << 20;
/// WE gives amounts in GB of 2^30 bytes.
const GB: f64 = (1u64 << 30) as f64;
/// The allowance whose end is the renewal date.
const MAIN_QUOTA: &str = "Main Quota";

/// Logs in and reads the line's allowance. Blocking: call it from
/// `spawn_blocking`.
pub fn fetch(number: &str, password: &str) -> Result<Reading, Failure> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let mut device = [0u8; 32];
    OsRng.fill_bytes(&mut device);
    let mut session = Session::new(hex(&device), now_ms());
    let call = |session: &Session, path: &str, body: Value| -> Result<Value, Fault> {
        let body = canonical(&body);
        let headers = session.headers(&body, now_ms());
        let reply =
            post(&agent, &format!("{BASE}/{path}"), &body, &headers).map_err(Fault::Broken)?;
        reply_body(reply)
    };
    let broken = |what: &str, fault: Fault| match fault {
        Fault::Declined(code) => trouble(&format!("WE turned down {what} (code {code})")),
        Fault::Broken(why) => trouble(&format!("{what}: {why}")),
    };

    let params = call(
        &session,
        "v1/common/querySysParams",
        json!({"paramsList": ["we.captcha.load.url", "we.captcha.merchant"]}),
    )
    .map_err(|fault| broken("the login settings", fault))?;
    let (captcha_url, merchant) = captcha_params(&params).map_err(|why| trouble(&why))?;
    let body =
        canonical(&json!({"merchantName": merchant, "serviceName": "Login", "identifier": number}));
    let headers = [
        ("Content-Type", "application/json; charset=utf-8".to_owned()),
        ("Origin", "https://my.te.eg".to_owned()),
    ];
    let reply = post(&agent, &captcha_url, &body, &headers)
        .map_err(|why| trouble(&format!("the captcha service: {why}")))?;
    let captcha = captcha_token(&reply)?;

    let account = account(number);
    let login = call(
        &session,
        "v1/auth/userAuthenticate",
        json!({
            "acctId": account,
            "password": password,
            "appLocale": "en-US",
            "isSelfcare": "Y",
            "isMobile": "N",
            "imgCacheKey": captcha,
            "imgCode": "",
            "isConvergent": "0",
        }),
    )
    .map_err(|fault| match fault {
        Fault::Declined(_) => {
            Failure::Refused("WE refused the login; check the number and password.".into())
        }
        fault => broken("the login", fault),
    })?;
    let (token, subscriber) = logged_in(&login).map_err(|why| trouble(&why))?;
    session.log_in(token);
    let offers = call(
        &session,
        "cz/v1/auth/getSubscribedOfferings",
        json!({"msisdn": account, "numberServiceType": "FBB", "groupId": ""}),
    )
    .map_err(|fault| broken("the plan", fault))?;
    let offer = main_offer(&offers).map_err(|why| trouble(&why))?;
    let buckets = call(
        &session,
        "cz/cbs/bb/queryFreeUnit",
        json!({"subscriberId": subscriber, "mainOfferId": offer}),
    )
    .map_err(|fault| broken("the allowance", fault))?;
    reading(&buckets, now_ms()).map_err(|why| trouble(&why))
}

/// A failure worth trying again later, in words for the page.
fn trouble(why: &str) -> Failure {
    Failure::Later(format!(
        "Beacon could not read WE's figure ({why}); it will try again later."
    ))
}

/// What went wrong with one call to WE.
enum Fault {
    /// WE answered with an error code.
    Declined(String),
    /// No usable answer.
    Broken(String),
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// The API names a line "FBB" and its number without the leading 0.
fn account(number: &str) -> String {
    format!("FBB{}", number.trim_start_matches('0'))
}

/// JSON with sorted keys and no spaces, as the site's `sortedStringify`.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let inner: Vec<String> = entries
                .into_iter()
                .map(|(key, value)| format!("{}:{}", Value::from(key.as_str()), canonical(value)))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", inner.join(","))
        }
        scalar => scalar.to_string(),
    }
}

type Key = [u8; 64];

fn hmac_sha512(key: &[u8], text: &[u8]) -> Key {
    let mut mac = Hmac::<Sha512>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(text);
    mac.finalize().into_bytes().into()
}

fn signing_key(seed: &str) -> Key {
    let raw = seed.as_bytes();
    hmac_sha512(&raw[..raw.len().min(24)], raw)
}

fn sign(key: &Key, text: &str) -> String {
    hex(&hmac_sha512(key, text.as_bytes()))
}

/// One my.te.eg session: the keys its requests are signed with.
struct Session {
    device_id: String,
    init_time: String,
    white_key: Key,
    /// From the session token, once logged in.
    login_key: Option<Key>,
    token: String,
}

impl Session {
    fn new(device_id: String, init_time: u64) -> Session {
        let init_time = init_time.to_string();
        Session {
            white_key: signing_key(&format!("{device_id}{init_time}")),
            device_id,
            init_time,
            login_key: None,
            token: String::new(),
        }
    }

    fn log_in(&mut self, token: String) {
        self.login_key = Some(signing_key(&format!("{token}{}", self.init_time)));
        self.token = token;
    }

    /// The headers for a request carrying `body`, sent at `client_time`
    /// (Unix milliseconds).
    fn headers(&self, body: &str, client_time: u64) -> Vec<(&'static str, String)> {
        let mut headers = vec![
            ("channelId", "702".to_owned()),
            ("csrftoken", self.token.clone()),
            ("deviceId", self.device_id.clone()),
            ("isCoporate", "false".to_owned()), // the API's own spelling
            ("isMobile", "false".to_owned()),
            ("isSelfcare", "true".to_owned()),
            ("systemType", String::new()),
        ];
        let mut signed = serde_json::Map::new();
        for (name, value) in headers
            .iter()
            .chain([&("x-init-time", self.init_time.clone())])
        {
            signed.insert((*name).to_owned(), Value::from(value.as_str()));
        }
        let signed = canonical(&Value::Object(signed));
        let keys = [
            (
                "whiteReqHeaderSign",
                "whiteReqBodySign",
                Some(&self.white_key),
            ),
            ("reqHeaderSign", "reqBodySign", self.login_key.as_ref()),
        ];
        for (header_sign, body_sign, key) in keys {
            if let Some(key) = key {
                headers.push((header_sign, sign(key, &signed)));
                headers.push((body_sign, sign(key, body)));
            }
        }
        headers.extend([
            ("Content-Type", "application/json".to_owned()),
            ("Accept", "application/json".to_owned()),
            ("Origin", "https://my.te.eg".to_owned()),
            ("Referer", "https://my.te.eg/echannel/".to_owned()),
            ("languageCode", "en-US".to_owned()),
            ("x-client-time", client_time.to_string()),
            ("x-init-time", self.init_time.clone()),
        ]);
        headers
    }
}

/// Sends `body` and reads the JSON reply. The error never holds the body,
/// the headers or the reply.
fn post(
    agent: &ureq::Agent,
    url: &str,
    body: &str,
    headers: &[(&'static str, String)],
) -> Result<Value, String> {
    let mut request = agent.post(url);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let mut response = request.send(body).map_err(|e| e.to_string())?;
    let text = response
        .body_mut()
        .with_config()
        .limit(REPLY_LIMIT)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("the reply is not JSON: {e}"))
}

/// The body of a reply from the account API, or why there is none.
fn reply_body(mut reply: Value) -> Result<Value, Fault> {
    let code = reply.pointer("/header/retCode").and_then(Value::as_str);
    match code {
        Some("0") => match reply.get_mut("body").map(Value::take) {
            Some(body) if !body.is_null() => Ok(body),
            _ => Err(Fault::Broken("the reply has no body".into())),
        },
        Some(code) => Err(Fault::Declined(
            code.chars()
                .filter(char::is_ascii_alphanumeric)
                .take(16)
                .collect(),
        )),
        None => Err(Fault::Broken("the reply has no result code".into())),
    }
}

fn text_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The captcha service's address and the merchant name to give it. The
/// address must be TE's own, over HTTPS: the number is sent there.
fn captcha_params(body: &Value) -> Result<(String, String), String> {
    let params = body
        .get("paramsList")
        .and_then(Value::as_array)
        .ok_or("the login settings are missing")?;
    let find = |key: &str| {
        params
            .iter()
            .find(|param| text_at(param, "key") == Some(key))
            .and_then(|param| text_at(param, "value"))
            .map(str::to_owned)
            .ok_or_else(|| format!("the login settings have no {key}"))
    };
    let url = find("we.captcha.load.url")?;
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or_default();
    if !(host == "te.eg" || host.ends_with(".te.eg")) {
        return Err("the captcha service is not at a te.eg address over HTTPS".into());
    }
    Ok((url, find("we.captcha.merchant")?))
}

/// The token the captcha service gives for this login, or why there is none.
fn captcha_token(reply: &Value) -> Result<String, Failure> {
    let status = text_at(reply, "status");
    if status == Some("Blocked") {
        return Err(Failure::Later(
            "WE's captcha service is refusing logins for this number for now; Beacon will try again later.".into(),
        ));
    }
    let token = text_at(reply, "token").filter(|token| !token.is_empty());
    let (Some("Success"), Some(token)) = (status, token) else {
        return Err(trouble("the captcha service gave no token"));
    };
    // A string or a boolean, depending on the day.
    let interaction = match reply.get("requireInteraction") {
        Some(Value::Bool(wanted)) => *wanted,
        Some(Value::String(wanted)) => wanted.eq_ignore_ascii_case("true"),
        _ => false,
    };
    if interaction {
        return Err(Failure::Later(
            "WE asked for a captcha; Beacon will try again later.".into(),
        ));
    }
    Ok(token.to_owned())
}

/// A string or a number, as an id is given.
fn id_at(value: &Value, key: &str) -> Option<Value> {
    value
        .get(key)
        .filter(|id| id.is_string() || id.is_number())
        .cloned()
}

/// The session token and the subscriber's id, from the login's reply.
fn logged_in(body: &Value) -> Result<(String, Value), String> {
    let token = text_at(body, "token")
        .filter(|token| !token.is_empty())
        .ok_or("the login gave no session")?;
    let subscriber = body
        .get("subscriber")
        .and_then(|subscriber| id_at(subscriber, "subscriberId"))
        .ok_or("the login named no subscriber")?;
    Ok((token.to_owned(), subscriber))
}

/// The id of the line's main plan.
fn main_offer(body: &Value) -> Result<Value, String> {
    body.get("offeringList")
        .and_then(Value::as_array)
        .and_then(|offers| offers.first())
        .and_then(|offer| id_at(offer, "mainOfferingId"))
        .ok_or_else(|| "the line has no plan".into())
}

/// One allowance on the line: the main quota or an add-on.
struct Allowance {
    /// When it ends, in Unix milliseconds.
    expires: i64,
    /// GB left of it, and GB it gave.
    current: f64,
    initial: f64,
    main: bool,
}

fn allowance(part: &Value) -> Result<Allowance, String> {
    let number = |key: &str| {
        let value = part.get(key)?;
        let number = value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())?;
        (number.is_finite() && number >= 0.0).then_some(number)
    };
    let missing = |key: &str| format!("an allowance has no usable {key}");
    Ok(Allowance {
        expires: number("expireTime").ok_or_else(|| missing("end"))? as i64,
        current: number("currentAmount").ok_or_else(|| missing("amount left"))?,
        initial: number("initialAmount").ok_or_else(|| missing("size"))?,
        main: text_at(part, "originType").is_some_and(|origin| origin.trim() == MAIN_QUOTA),
    })
}

/// The line's allowances as one figure: what is left, out of what, until
/// when. Allowances that have ended are left out, and so are those used up
/// (a spent add-on stays listed until it ends) unless nothing at all is
/// left. The renewal date is the day the main quota ends. The top-level
/// totals of a bucket are not used: they count add-ons with their own ends.
fn reading(buckets: &Value, now_ms: u64) -> Result<Reading, String> {
    let buckets = buckets.as_array().ok_or("the allowance is not a list")?;
    let mut parts = Vec::new();
    for bucket in buckets {
        let list = match bucket.get("freeUnitBeanDetailList") {
            None | Some(Value::Null) => continue,
            Some(list) => list.as_array().ok_or("an allowance list is not a list")?,
        };
        for part in list {
            let part = allowance(part)?;
            if part.expires > now_ms as i64 {
                parts.push(part);
            }
        }
    }
    if parts.is_empty() {
        return Err("the line has no current allowance".into());
    }
    let main = parts.iter().find(|part| part.main).unwrap_or(&parts[0]);
    let renews = Local
        .timestamp_millis_opt(main.expires)
        .single()
        .ok_or("the main allowance's end is not a date")?;
    let any_left = parts.iter().any(|part| part.current > 0.0);
    let live = parts.iter().filter(|part| !any_left || part.current > 0.0);
    let (left, all) = live.fold((0.0, 0.0), |(left, all), part| {
        (left + part.current, all + part.initial)
    });
    Ok(Reading {
        remaining: (left * GB).round() as u64,
        total: (all * GB).round() as u64,
        renews_on: renews.format("%Y-%m-%d").to_string(),
        taken_at: now_ms / 1000,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The expected values below come from the functions of the reference
    // client (`signing_key`, `sign`, `canonical_json` and `reading` of the
    // we-quota script), run on the same inputs.
    const DEVICE: &str = "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f";
    const INIT: u64 = 1_764_540_000_123;
    const TOKEN: &str = "T0KEN-abc.def_123";

    fn header<'a>(headers: &'a [(&'static str, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn json_is_written_as_the_site_writes_it() {
        let odd = json!({"b": [1, {"z": "q\"uo\\te", "a": "سلام\n\t\u{1}"}], "a": true, "c": null, "B": "x/y"});
        assert_eq!(
            canonical(&odd),
            r#"{"B":"x/y","a":true,"b":[1,{"a":"سلام\n\t\u0001","z":"q\"uo\\te"}],"c":null}"#
        );
        assert_eq!(
            sign(&signing_key(&format!("{DEVICE}{INIT}")), &canonical(&odd)),
            "aaabbd77a95669478f12825aea95e094ae57ef5035abb4d7c206319cbf4eb3564101de7833bd4cc7e5facd40735b5f3e910bc288a03a78385372cfef52fc6108"
        );
        assert_eq!(
            canonical(&json!({"subscriberId": 12345678, "mainOfferId": "OFR-9"})),
            r#"{"mainOfferId":"OFR-9","subscriberId":12345678}"#
        );
    }

    #[test]
    fn keys_are_derived_from_their_seeds() {
        assert_eq!(
            hex(&signing_key(&format!("{DEVICE}{INIT}"))),
            "86b89feb71ba3976786e86dc3172405a5991cb8ee117db9aa0f7ae9b15961dd40c0f2083f4d3e4f1a9eb017bc7d32aaade71dac5b0cbfd461a93f697ae5d029f"
        );
        assert_eq!(
            hex(&signing_key(&format!("{TOKEN}{INIT}"))),
            "57f7d18b373a726382b30c45a24bae7ac02ee3bdc388026ee1ff31654654fe78877d586bea956c645a0d5c484ad4339c3ddcda998a12c08bb68ab1246d3598bf"
        );
    }

    #[test]
    fn requests_are_signed_with_the_white_key_then_both() {
        let mut session = Session::new(DEVICE.into(), INIT);
        let body =
            canonical(&json!({"paramsList": ["we.captcha.load.url", "we.captcha.merchant"]}));
        assert_eq!(
            body,
            r#"{"paramsList":["we.captcha.load.url","we.captcha.merchant"]}"#
        );
        let headers = session.headers(&body, 99);
        assert_eq!(
            header(&headers, "whiteReqHeaderSign"),
            Some("232a11851c3215344f97605f8cf0f5184add46c6ca518c504b7d7b060c4a00c38b9a377906e8604848e35893d1acfb92daa86e00a83961685e54d55c3f9f7a60")
        );
        assert_eq!(
            header(&headers, "whiteReqBodySign"),
            Some("7f11fb653ef92b4d02c8a0dfa04c4bdca4d4d46ad66e1b4ac681a403a19f14dcd28b404a78d0f3b27a1fcf5e005653b81c4126d1d31c5a45e1a707b651479d62")
        );
        assert_eq!(header(&headers, "reqHeaderSign"), None);
        assert_eq!(header(&headers, "csrftoken"), Some(""));
        assert_eq!(header(&headers, "x-init-time"), Some("1764540000123"));
        assert_eq!(header(&headers, "x-client-time"), Some("99"));

        session.log_in(TOKEN.into());
        let body = canonical(&json!({"subscriberId": 12345678, "mainOfferId": "OFR-9"}));
        let headers = session.headers(&body, 99);
        assert_eq!(header(&headers, "csrftoken"), Some(TOKEN));
        assert_eq!(
            header(&headers, "whiteReqHeaderSign"),
            Some("1bc2fb0f2767111d9391229024350658bbcd0290e3d7f79c326e0eed3a51e24609f0fa5be144d35a70d988e5a36419a7a6a788f84addf054970741b807b99527")
        );
        assert_eq!(
            header(&headers, "reqHeaderSign"),
            Some("937c6df3b3c5af2333cab873dca6c27bd19304b84f5e31fa1334ba0552130526764c00d29701189bad314a50cb0c3c6c636909cf8dd1a27d9a81de0b503b0861")
        );
        assert_eq!(
            header(&headers, "reqBodySign"),
            Some("dd6752a222f5cfb252f96fdadb4a727b396e63cb64e531c5be7506178ec22be13aa50d07910a054097db870f402086eca5fe0bc8cbd5e2cd427ac442b389e7dc")
        );
    }

    #[test]
    fn a_line_is_named_without_its_leading_zero() {
        assert_eq!(account("0223456789"), "FBB223456789");
    }

    #[test]
    fn replies_are_read_or_say_what_is_wrong() {
        let body = reply_body(json!({"header": {"retCode": "0"}, "body": {"x": 1}}));
        assert!(matches!(body, Ok(body) if body == json!({"x": 1})));
        let declined =
            reply_body(json!({"header": {"retCode": "1001\"<x>", "errorMsg": "Dear Customer"}}));
        assert!(matches!(declined, Err(Fault::Declined(code)) if code == "1001x"));
        for broken in [
            json!({}),
            json!({"header": {"retCode": 0}}),
            json!({"header": {"retCode": "0"}, "body": null}),
            json!([1]),
        ] {
            assert!(matches!(reply_body(broken), Err(Fault::Broken(_))));
        }
    }

    #[test]
    fn the_captcha_service_must_be_tes_own() {
        let params = |url: &str| {
            json!({"paramsList": [
                {"key": "we.captcha.load.url", "value": url},
                {"key": "we.captcha.merchant", "value": "WE-Merchant"},
            ]})
        };
        assert_eq!(
            captcha_params(&params("https://captcha.te.eg/api/load")),
            Ok((
                "https://captcha.te.eg/api/load".into(),
                "WE-Merchant".into()
            ))
        );
        for bad in [
            "http://captcha.te.eg/load",
            "https://captcha.te.eg.evil.example/",
            "https://evilte.eg/",
            "captcha.te.eg",
        ] {
            assert!(captcha_params(&params(bad)).is_err(), "{bad}");
        }
        assert!(captcha_params(&json!({"paramsList": []})).is_err());
        assert!(captcha_params(&json!({})).is_err());
    }

    #[test]
    fn a_captcha_that_wants_a_person_means_later() {
        let token = |reply: Value| captcha_token(&reply);
        assert_eq!(
            token(json!({"status": "Success", "token": "abc", "requireInteraction": "false"})).ok(),
            Some("abc".into())
        );
        assert_eq!(
            token(json!({"status": "Success", "token": "abc"})).ok(),
            Some("abc".into())
        );
        for wants in [json!("True"), json!(true)] {
            let failure = token(
                json!({"status": "Success", "token": "abc", "requireInteraction": wants, "captcha": "data:image/png;base64,AAAA"}),
            );
            assert!(
                matches!(failure, Err(Failure::Later(text)) if text.contains("captcha; Beacon will try again later"))
            );
        }
        assert!(
            matches!(token(json!({"status": "Blocked"})), Err(Failure::Later(text)) if text.contains("refusing logins"))
        );
        for odd in [
            json!({"status": "Error", "token": "abc"}),
            json!({"status": "Success", "token": ""}),
            json!(null),
        ] {
            assert!(matches!(token(odd), Err(Failure::Later(_))));
        }
    }

    #[test]
    fn the_login_and_the_plan_are_read() {
        let login = json!({"token": "tok", "subscriber": {"subscriberId": 12345678, "custName": "Masked Name"}});
        assert_eq!(logged_in(&login), Ok(("tok".into(), json!(12345678))));
        assert_eq!(
            logged_in(&json!({"token": "tok", "subscriber": {"subscriberId": "S-1"}})).map(|l| l.1),
            Ok(json!("S-1"))
        );
        assert!(logged_in(&json!({"token": "", "subscriber": {"subscriberId": 1}})).is_err());
        assert!(logged_in(&json!({"token": "tok", "subscriber": {"subscriberId": [1]}})).is_err());
        assert!(logged_in(&json!({"token": "tok"})).is_err());

        let offers =
            json!({"offeringList": [{"mainOfferingId": "OFR-9", "offeringName": "Super 140"}]});
        assert_eq!(main_offer(&offers), Ok(json!("OFR-9")));
        assert!(main_offer(&json!({"offeringList": []})).is_err());
        assert!(main_offer(&json!({"offeringList": {}})).is_err());
    }

    /// Noon UTC on a day, in milliseconds: the same local date anywhere
    /// within eleven hours of UTC.
    fn noon(y: i32, m: u32, d: u32) -> i64 {
        chrono::NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }

    fn part(origin: &str, current: f64, initial: f64, expires: i64) -> Value {
        json!({"originType": origin, "offeringName": "Masked", "currentAmount": current, "initialAmount": initial, "expireTime": expires})
    }

    const NOW_MS: u64 = 1_796_115_600_000; // 2026-12-01 09:00 UTC

    #[test]
    fn allowances_add_up_to_one_figure() {
        // Top-level totals that count everything, as WE's do: not used.
        let buckets = json!([{"freeUnitTypeName": "Internet", "remain": 47.75, "total": 235, "used": 1,
        "freeUnitBeanDetailList": [
            part("Add-On ", 0.0, 20.0, noon(2026, 12, 20)),
            part("Main Quota ", 37.25, 140.0, noon(2026, 12, 17)),
            part("Add-On", 10.5, 25.0, noon(2026, 12, 28)),
            part("Add-On", 50.0, 50.0, noon(2026, 11, 30)),
        ]}]);
        assert_eq!(
            reading(&buckets, NOW_MS),
            Ok(Reading {
                remaining: 51_271_172_096,
                total: 177_167_400_960,
                renews_on: "2026-12-17".into(),
                taken_at: 1_796_115_600,
            })
        );
        // All used up: then the spent ones count, so the allowance is known.
        let spent = json!([{"freeUnitBeanDetailList": [
            part("Main Quota", 0.0, 140.0, noon(2026, 12, 17)),
            part("Add-On", 0.0, 20.0, noon(2026, 12, 20)),
        ]}]);
        let figure = reading(&spent, NOW_MS).unwrap();
        assert_eq!((figure.remaining, figure.total), (0, 171_798_691_840));
        // Without a main quota the first allowance sets the date; amounts
        // may come as text.
        let addon = json!([{"freeUnitBeanDetailList": [
            {"originType": "Add-On", "currentAmount": "2.5", "initialAmount": "10", "expireTime": noon(2026, 12, 9)},
        ]}, {"freeUnitTypeName": "Voice"}]);
        let figure = reading(&addon, NOW_MS).unwrap();
        assert_eq!(
            (figure.remaining, figure.renews_on.as_str()),
            (5 * (1 << 29), "2026-12-09")
        );
    }

    #[test]
    fn odd_allowances_are_described_not_trusted() {
        let now = NOW_MS;
        for (buckets, why) in [
            (json!({}), "not a list"),
            (json!([]), "no current allowance"),
            (
                json!([{"freeUnitBeanDetailList": [part("Main Quota", 1.0, 2.0, noon(2026, 11, 1))]}]),
                "no current allowance",
            ),
            (json!([{"freeUnitBeanDetailList": "none"}]), "not a list"),
            (
                json!([{"freeUnitBeanDetailList": [{"currentAmount": 1, "initialAmount": 2}]}]),
                "end",
            ),
            (
                json!([{"freeUnitBeanDetailList": [part("Main Quota", -1.0, 2.0, noon(2026, 12, 17))]}]),
                "amount left",
            ),
            (
                json!([{"freeUnitBeanDetailList": [{"currentAmount": 1, "initialAmount": "lots", "expireTime": noon(2026, 12, 17)}]}]),
                "size",
            ),
        ] {
            let error = reading(&buckets, now).unwrap_err();
            assert!(error.contains(why), "{error} / {why}");
        }
    }
}
