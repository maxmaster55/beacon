//! Puts the queues for fair sharing in place where the modem shares the home
//! subnet, and takes them away again. `render::tc` says what they are.
//!
//! They carry marks of Beacon's own, so they are found on whichever port they
//! are, also after a restart, and nothing else is ever removed.

use std::path::Path;

use beacon_proto::net::LAN_BRIDGE;

use crate::observe::{self, Queue};
use crate::render::{DOWN_IFACE, FILTER_BLOCK, QUEUE_HANDLE};
use crate::system::{ifindex, output};

async fn queues() -> Result<Vec<Queue>, String> {
    let found = observe::parse_queues(&output("tc", &["qdisc", "show"]).await?);
    // Even a machine without a network has one, on `lo`.
    if found.is_empty() {
        return Err("tc qdisc show: no queue in its answer".into());
    }
    Ok(found)
}

/// The bytes that came from the internet for the download queue, with those
/// it dropped, since [`set`].
pub async fn given() -> Option<u64> {
    let block = FILTER_BLOCK.to_string();
    let args = ["-s", "-j", "filter", "show", "block", &block];
    observe::parse_redirected(&output("tc", &args).await.ok()?)
}

/// Whether a queue is one of [`set`]'s, and where on its port it is.
fn ours(queue: &Queue) -> Option<&'static str> {
    if queue.block == FILTER_BLOCK {
        Some("ingress")
    } else if queue.root && queue.handle == QUEUE_HANDLE && queue.dev != DOWN_IFACE {
        Some("root")
    } else {
        None
    }
}

/// Takes away all that [`set`] put in place. Returns what was done.
pub async fn clear() -> Vec<String> {
    let mut log = Vec::new();
    let waiting = ifindex(DOWN_IFACE).is_some();
    let mut found = match queues().await {
        Ok(found) => found,
        Err(e) => {
            if waiting {
                beacon_kit::log!("{e}");
            }
            return log;
        }
    };
    // What leads to the download queue goes before the queue does: without
    // it, the kernel would drop every download.
    let mut still_led_there = false;
    found.sort_by_key(|queue| queue.root);
    for queue in &found {
        let Some(place) = ours(queue) else { continue };
        let args = ["qdisc", "del", "dev", &queue.dev, place];
        match output("tc", &args).await {
            Ok(_) => log.push(format!("tc {}", args.join(" "))),
            Err(e) => {
                still_led_there |= !queue.root;
                beacon_kit::log!("{e}");
            }
        }
    }
    if waiting && !still_led_there {
        match output("ip", &["link", "delete", DOWN_IFACE]).await {
            Ok(_) => log.push(format!("Removed {DOWN_IFACE}.")),
            Err(e) => beacon_kit::log!("{e}"),
        }
    }
    log
}

/// Takes away the CAKE queues that the other ways of connecting put on whole
/// ports, `ports` being where, and an earlier Beacon on the home bridge.
/// Returns what was done, and the ports whose queue may still be there.
pub async fn clear_whole_ports(mut ports: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut log = Vec::new();
    let found = match queues().await {
        Ok(found) => found,
        Err(e) => {
            beacon_kit::log!("{e}");
            return (log, ports);
        }
    };
    let whole = |queue: &Queue, dev: &str| queue.dev == dev && queue.root && queue.kind == "cake";
    ports.push(LAN_BRIDGE.to_owned());
    let mut left = Vec::new();
    for dev in ports {
        if !found.iter().any(|queue| whole(queue, &dev)) {
            continue;
        }
        let args = ["qdisc", "del", "dev", &dev, "root"];
        match output("tc", &args).await {
            Ok(_) => log.push(format!("tc {}", args.join(" "))),
            Err(e) => {
                beacon_kit::log!("{e}");
                left.push(dev);
            }
        }
    }
    (log, left)
}

/// Puts `lines` in place, after taking away what was there from before. All
/// of them, or none: after a failure nothing of them is left.
pub async fn set(lines: &[Vec<String>]) -> Result<Vec<String>, String> {
    // Without a look at what is there, nothing could be taken away again.
    queues().await?;
    let mut log = clear().await;
    match add(lines).await {
        Ok(done) => {
            log.extend(done);
            Ok(log)
        }
        Err(why) => {
            clear().await;
            Err(format!(
                "Fair sharing could not be switched on, so none of it was left in place. {why}"
            ))
        }
    }
}

async fn add(lines: &[Vec<String>]) -> Result<Vec<String>, String> {
    let mut log = Vec::new();
    // Loaded by itself, the module makes two devices nobody asked for. One
    // that is loaded, or built in, needs nothing.
    let _ = output("modprobe", &["ifb", "numifbs=0"]).await;
    for args in [
        ["link", "add", DOWN_IFACE, "type", "ifb"].as_slice(),
        &["link", "set", DOWN_IFACE, "up"],
    ] {
        output("ip", args).await.map_err(explain)?;
        log.push(format!("ip {}", args.join(" ")));
    }
    for line in lines {
        let args: Vec<&str> = line.iter().map(String::as_str).collect();
        output("tc", &args).await.map_err(explain)?;
        log.push(format!("tc {}", args.join(" ")));
    }
    Ok(log)
}

/// What the kernel's shortest answers mean here.
fn explain(message: String) -> String {
    let says = |words: &[&str]| words.iter().any(|word| message.contains(word));
    let why = if says(&["File exists"]) && says(&[DOWN_IFACE]) {
        "The device it used before could not be removed."
    } else if says(&["Exclusivity flag on", "NLM_F_REPLACE needed", "File exists"]) {
        "Something other than Beacon already queues or filters traffic there; `tc qdisc show` says what. Remove that first."
    } else if says(&[
        "kind is unknown",
        "Unknown device type",
        "Unknown qdisc",
        "Failed to load",
    ]) {
        "This kernel lacks a part it needs: sch_cake, sch_prio, sch_ingress, ifb, cls_flower or act_mirred."
    } else {
        return message;
    };
    format!("{why} ({message})")
}

/// Whether downloads can pass their queue. While they cannot, the kernel
/// drops them, so it is looked at often.
pub fn passes() -> bool {
    let flags = std::fs::read_to_string(Path::new("/sys/class/net").join(DOWN_IFACE).join("flags"));
    let flags = flags
        .ok()
        .and_then(|hex| u32::from_str_radix(hex.trim().trim_start_matches("0x"), 16).ok());
    flags.is_some_and(|flags| flags & libc::IFF_UP as u32 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_marked_queues_are_ours() {
        // The second port has a queue of a kind that `tc` does not know.
        let text = "qdisc noqueue 0: dev lo root refcnt 2 \n\
            qdisc mq 0: dev eno1 root \n\
            qdisc cake_mq 8009: dev eno5 root refcnt 2 [Unknown qdisc, optlen=140] \n\
            qdisc prio bea: dev eno2 root refcnt 3 bands 2 priomap 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1\n\
            qdisc cake 8005: dev eno2 parent bea:1 bandwidth 2380Kbit besteffort dual-srchost nat\n\
            qdisc ingress ffff: dev eno2 parent ffff:fff1 ingress_block 3050 ---------------- \n\
            qdisc clsact ffff: dev eno3 parent ffff:fff1 \n\
            qdisc ingress ffff: dev eno4 parent ffff:fff1 ingress_block 7 ---------------- \n\
            qdisc cake 8003: dev eno3 root refcnt 2 bandwidth 2660Kbit diffserv3 nat\n\
            qdisc cake bea: dev beacon-down root refcnt 2 bandwidth 17850Kbit besteffort nat ingress\n";
        let found: Vec<_> = observe::parse_queues(text)
            .iter()
            .filter_map(|queue| ours(queue).map(|place| format!("{} {place}", queue.dev)))
            .collect();
        assert_eq!(found, ["eno2 root", "eno2 ingress"]);
        assert!(observe::parse_queues("no queues\n").is_empty());
    }

    #[test]
    fn a_refusal_says_what_to_do() {
        let taken = explain(
            "tc qdisc add dev eno1 root: Error: Exclusivity flag on, cannot modify.".into(),
        );
        assert!(
            taken.starts_with("Something other than Beacon") && taken.contains("dev eno1 root")
        );
        let left =
            explain("ip link add beacon-down type ifb: RTNETLINK answers: File exists".into());
        assert!(left.starts_with("The device it used before"));
        assert!(explain("ip link add: Error: Unknown device type.".into()).contains("sch_cake"));
        assert_eq!(explain("tc: no such file".into()), "tc: no such file");
    }
}
