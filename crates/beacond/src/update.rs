//! Beacon's own updates, from this repository's GitHub releases.
//!
//! A check reads the releases, skips drafts and pre-releases, and takes the
//! newest one whose version is above this build's. It downloads that
//! release's tarball for this machine and the sha256 published beside it,
//! and keeps the tarball only when they match. Nothing is installed until
//! the person says so: then the tarball is unpacked, its `beacond` is tried,
//! and it and the page are swapped into place, each old copy kept as
//! `.prev`, and systemd restarts the service. That needs the layout
//! `scripts/install.sh` makes, so anything else is told why it cannot.

use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beacon_kit::auth::sha256_hex;
use beacon_proto::net::{Release, ServerMsg};
use serde_json::Value;

use crate::{system, Shared};

/// Where the last release that was said to be out is kept.
const SAID_KEY: &str = "release_said";

/// This repository's releases.
const RELEASES: &str = "https://api.github.com/repos/maxmaster55/beacon/releases";
/// How often an installed Beacon looks for a new release.
const EVERY: Duration = Duration::from_secs(24 * 3600);
/// How long after starting it first looks: the line may only just be up.
const FIRST: Duration = Duration::from_secs(60);
/// Where `scripts/install.sh` puts things.
const INSTALL_BIN: &str = "/usr/local/bin/beacond";
const INSTALL_WEB: &str = "/usr/local/share/beacon/web";
const INSTALL_DATA: &str = "/var/lib/beacon";
const UNIT: &str = "beacon.service";
/// The largest release that is downloaded.
const MAX_RELEASE: u64 = 128 * 1024 * 1024;

/// A downloaded release whose checksum matched.
#[derive(Clone)]
struct Staged {
    version: String,
    /// Checked again when it is installed.
    sum: String,
}

/// What is known now, and the one check or install that may run at a time.
pub struct Updates {
    known: Mutex<Release>,
    staged: Mutex<Option<Staged>>,
    busy: tokio::sync::Mutex<()>,
    /// The folder releases are kept and unpacked in.
    folder: PathBuf,
    /// Why this Beacon cannot replace itself, if it cannot.
    cannot: Option<String>,
}

pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Whether this process is the service the installer made, laid out as the
/// installer does it. If not, says why it cannot be replaced from here.
fn cannot_install(data: &Path, web: &Path) -> Option<String> {
    let service = std::fs::read_to_string("/proc/self/cgroup")
        .is_ok_and(|text| text.lines().any(|line| line.ends_with(&format!("/{UNIT}"))));
    let layout = std::env::current_exe().is_ok_and(|exe| exe == Path::new(INSTALL_BIN))
        && data == Path::new(INSTALL_DATA)
        && web == Path::new(INSTALL_WEB);
    if service && layout && system::is_root() {
        None
    } else {
        Some("This Beacon was not set up by the installer, so it does not replace itself. Update it the way you installed it.".into())
    }
}

impl Updates {
    pub fn new(data: &Path, web: &Path) -> Updates {
        let cannot = cannot_install(data, web);
        Updates {
            known: Mutex::new(Release {
                current: current().to_owned(),
                can_install: cannot.is_none(),
                ..Release::default()
            }),
            staged: Mutex::default(),
            busy: tokio::sync::Mutex::default(),
            folder: data.join("update"),
            cannot,
        }
    }

    pub fn known(&self) -> Release {
        self.known.lock().unwrap().clone()
    }
}

/// The releases API. `BEACON_RELEASES_URL` points it elsewhere, for tests.
fn releases_url() -> Option<String> {
    std::env::var("BEACON_RELEASES_URL").ok()
}

/// The release tarball for this build, as `scripts/release.sh` names it.
fn asset() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("beacon-linux-amd64.tar.gz"),
        "aarch64" => Some("beacon-linux-arm64.tar.gz"),
        _ => None,
    }
}

/// `v1.2.3` or `1.2.3` as numbers. A suffix such as `-rc1` is not a stable
/// version and is refused.
fn version(tag: &str) -> Option<[u64; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut next = || parts.next()?.parse().ok();
    let version = [next()?, next()?, next()?];
    parts.next().is_none().then_some(version)
}

/// A release to download: its version and where its two files are.
#[derive(Debug, PartialEq)]
struct Found {
    version: String,
    tarball: String,
    checksum: String,
}

/// The newest stable release above `current` that has the file `asset`,
/// from the releases API's answer.
fn newest(releases: &Value, current: &str, asset: &str) -> Result<Option<Found>, String> {
    let list = releases
        .as_array()
        .ok_or("the releases list was not a list")?;
    let have = version(current).unwrap_or_default();
    let mut best: Option<([u64; 3], Found)> = None;
    for release in list {
        let flag = |key: &str| release[key].as_bool().unwrap_or(true);
        if flag("draft") || flag("prerelease") {
            continue;
        }
        let Some(number) = release["tag_name"].as_str().and_then(version) else {
            continue;
        };
        if number <= have || best.as_ref().is_some_and(|(b, _)| *b >= number) {
            continue;
        }
        let url = |file: &str| {
            release["assets"]
                .as_array()?
                .iter()
                .find(|a| a["name"].as_str() == Some(file))?["browser_download_url"]
                .as_str()
                .map(str::to_owned)
        };
        let (Some(tarball), Some(checksum)) = (url(asset), url(&format!("{asset}.sha256"))) else {
            continue;
        };
        let [major, minor, patch] = number;
        let version = format!("{major}.{minor}.{patch}");
        best = Some((
            number,
            Found {
                version,
                tarball,
                checksum,
            },
        ));
    }
    Ok(best.map(|(_, found)| found))
}

/// `url`'s body, up to `limit` bytes.
fn get(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    // Plain http only to this machine, where tests serve pretend releases.
    let local = url.starts_with("http://127.0.0.1:");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(!local)
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent(format!("beacon/{}", current()))
        .build()
        .into();
    let mut response = agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{url}: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{url} is larger than it should be"));
    }
    Ok(bytes)
}

/// The first word of a `sha256sum` line, when it is a sha256.
fn published_sum(text: &[u8]) -> Option<String> {
    let word = String::from_utf8_lossy(text)
        .split_whitespace()
        .next()?
        .to_ascii_lowercase();
    (word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit())).then_some(word)
}

fn file_matches(path: &Path, sum: &str) -> bool {
    std::fs::read(path).is_ok_and(|bytes| sha256_hex(&bytes) == sum)
}

fn tarball(folder: &Path) -> PathBuf {
    folder.join("beacon.tar.gz")
}

/// Looks for a newer release and downloads it, unless the copy kept from an
/// earlier check still matches. `Ok(None)` when there is none. Blocking.
/// `latest` is set as soon as one is known to exist.
fn check(folder: &Path, latest: &mut Option<String>) -> Result<Option<Staged>, String> {
    let asset = asset().ok_or_else(|| {
        format!(
            "Beacon publishes releases for amd64 and arm64; this machine is {}.",
            std::env::consts::ARCH
        )
    })?;
    let kept = tarball(folder);
    let found = get(
        releases_url().as_deref().unwrap_or(RELEASES),
        4 * 1024 * 1024,
    )
    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string()))
    .and_then(|list| newest(&list, current(), asset))
    .map_err(|e| format!("Could not look for a new Beacon: {e}"))?;
    let Some(found) = found else {
        let _ = std::fs::remove_file(&kept);
        return Ok(None);
    };
    let version = found.version;
    *latest = Some(version.clone());
    let sum = get(&found.checksum, 4096)
        .map_err(|e| {
            format!("Beacon {version} is out, but its checksum could not be downloaded: {e}")
        })
        .and_then(|text| {
            published_sum(&text).ok_or(format!(
                "Beacon {version} is out, but its checksum file holds no sha256."
            ))
        })?;
    if !file_matches(&kept, &sum) {
        let bytes = get(&found.tarball, MAX_RELEASE)
            .map_err(|e| format!("Beacon {version} is out, but it could not be downloaded: {e}"))?;
        if sha256_hex(&bytes) != sum {
            return Err(format!("Beacon {version} was downloaded, but it does not match its published checksum, so it was thrown away."));
        }
        private_folder(folder)
            .and_then(|()| std::fs::write(&kept, &bytes))
            .map_err(|e| format!("Beacon {version} could not be kept: {e}"))?;
    }
    Ok(Some(Staged { version, sum }))
}

/// Makes a folder only this user can look into, unless it is there.
fn private_folder(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

fn remove(path: &Path) {
    let folder = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
    let _ = if folder {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
}

/// Copies plain files and folders, readable by all; anything else, such as
/// a link, is refused.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    let mode = if meta.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        0o755
    } else if meta.is_file() {
        std::fs::copy(from, to)?;
        if meta.permissions().mode() & 0o111 != 0 {
            0o755
        } else {
            0o644
        }
    } else {
        return Err(std::io::Error::other(
            "a release holds plain files and folders only",
        ));
    };
    std::fs::set_permissions(to, std::fs::Permissions::from_mode(mode))
}

/// `path` with something before and after its name, in the same folder.
fn beside(path: &Path, before: &str, after: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{before}{name}{after}"))
}

/// Moves `fresh` to `to`, keeping what was there as `.prev`. If it fails,
/// `to` is as it was.
fn swap(fresh: &Path, to: &Path) -> std::io::Result<()> {
    let prev = beside(to, "", ".prev");
    let had = to.exists();
    if had {
        remove(&prev);
        std::fs::rename(to, &prev)?;
    }
    let moved = std::fs::rename(fresh, to);
    if moved.is_err() && had {
        let _ = std::fs::rename(&prev, to);
    }
    moved
}

/// Unpacks the release kept in `folder` and puts its server and page at
/// `bin` and `web`. Everything that can go wrong with the release is found
/// out before the first of them is replaced. Blocking.
fn install(folder: &Path, staged: &Staged, bin: &Path, web: &Path) -> Result<(), String> {
    let version = &staged.version;
    let archive = tarball(folder);
    if !file_matches(&archive, &staged.sum) {
        return Err(format!(
            "The downloaded Beacon {version} is gone or changed. Look for it again."
        ));
    }
    let unpacked = folder.join("unpacked");
    let (new_bin, new_web) = (beside(bin, ".", ".new"), beside(web, ".", ".new"));
    let clear = || [&unpacked, &new_bin, &new_web].map(|path| remove(path));
    clear();
    let result = (|| {
        private_folder(&unpacked).map_err(|e| e.to_string())?;
        run(Command::new("tar")
            .args(["--no-same-owner", "-xzf"])
            .arg(&archive)
            .arg("-C")
            .arg(&unpacked))?;
        let release = unpacked.join("beacon");
        if !release.join("web/index.html").is_file() {
            return Err("the release holds no page".to_owned());
        }
        for (from, to) in [("beacond", &new_bin), ("web", &new_web)] {
            copy_tree(&release.join(from), to).map_err(|e| format!("cannot copy {from}: {e}"))?;
        }
        let said = run(Command::new(&new_bin).arg("--version"))?;
        if said.trim() != format!("beacond {version}") {
            return Err(format!("it says it is \"{}\"", said.trim()));
        }
        swap(&new_web, web).map_err(|e| format!("cannot replace {}: {e}", web.display()))?;
        if let Err(e) = swap(&new_bin, bin) {
            // The old server goes with the old page.
            remove(web);
            let _ = std::fs::rename(beside(web, "", ".prev"), web);
            return Err(format!("cannot replace {}: {e}", bin.display()));
        }
        Ok(())
    })();
    clear();
    result.map_err(|e| format!("Beacon {version} was not installed, and nothing changed: {e}"))
}

/// Runs a program and returns what it printed, or why it failed.
fn run(command: &mut Command) -> Result<String, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let out = command.output().map_err(|e| format!("{name}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{name}: {} {}", out.status, err.trim()))
    }
}

/// Remembers what is known and tells every open page.
fn tell(shared: &Shared, change: impl FnOnce(&mut Release)) {
    let known = {
        let mut known = shared.updates.known.lock().unwrap();
        change(&mut known);
        known.clone()
    };
    let _ = shared.wire.send(ServerMsg::Release(known));
}

/// Looks for a new release now, and downloads it if there is one.
async fn look(shared: &Shared) {
    let updates = &shared.updates;
    let Ok(_one) = updates.busy.try_lock() else {
        return;
    };
    tell(shared, |known| {
        known.text = "Looking for a new version.".into()
    });
    let folder = updates.folder.clone();
    let (latest, found) = tokio::task::spawn_blocking(move || {
        let mut latest = None;
        let found = check(&folder, &mut latest);
        (latest, found)
    })
    .await
    .unwrap_or_else(|_| (None, Err("The check was interrupted.".into())));
    match found {
        Ok(staged) => {
            // Said once per version, not once a day or after each restart.
            let news = latest.is_some() && shared.db.get(SAID_KEY) != latest;
            let text = match (&latest, &updates.cannot) {
                (None, _) => format!("Beacon {} is the newest version.", current()),
                (Some(version), None) => format!("Beacon {version} is out, and downloaded."),
                (Some(version), Some(why)) => format!("Beacon {version} is out. {why}"),
            };
            if let Some(version) = latest.as_ref().filter(|_| news) {
                shared.db.set(SAID_KEY, version);
                shared.emit(text.clone());
            }
            updates.staged.lock().unwrap().clone_from(&staged);
            tell(shared, |known| {
                known.ready = staged.is_some();
                known.latest = latest;
                known.text = text;
            });
        }
        // What an earlier check downloaded is still there to install.
        Err(message) => tell(shared, |known| {
            known.latest = latest.or(known.latest.take());
            known.text = message;
        }),
    }
}

/// Looks in the background; every open page is told how it went.
pub fn check_now(shared: &Arc<Shared>) {
    if shared.system.is_demo() && releases_url().is_none() {
        tell(shared, |known| {
            known.text = "The demo does not look for updates.".into();
        });
        return;
    }
    let shared = shared.clone();
    tokio::spawn(async move { look(&shared).await });
}

/// Installs the downloaded release and has systemd restart into it.
pub async fn install_now(shared: &Arc<Shared>) -> Result<(), String> {
    let updates = &shared.updates;
    if let Some(why) = &updates.cannot {
        return Err(why.clone());
    }
    let _one = updates
        .busy
        .try_lock()
        .map_err(|_| "Beacon is still looking for a new version.")?;
    let staged = updates
        .staged
        .lock()
        .unwrap()
        .clone()
        .ok_or("There is no new version downloaded. Look for one first.")?;
    // No change to the network starts while this one is being replaced, and
    // none is waiting for Keep: a restart would undo it.
    let _applying = shared
        .applying
        .try_lock()
        .map_err(|_| "Beacon is changing the network. Try again in a moment.")?;
    if shared.stage.lock().unwrap().waits_for_keep() {
        return Err("New settings are waiting for you to keep them. Do that first, or put the earlier ones back.".into());
    }
    let version = staged.version.clone();
    let folder = updates.folder.clone();
    tokio::task::spawn_blocking(move || {
        install(
            &folder,
            &staged,
            Path::new(INSTALL_BIN),
            Path::new(INSTALL_WEB),
        )
    })
    .await
    .map_err(|_| "The update was interrupted.")??;
    // Installed: a second click must not put it over the `.prev` copies of
    // the version that worked.
    *updates.staged.lock().unwrap() = None;
    remove(&tarball(&updates.folder));
    let text = format!("Beacon {version} is installed. Restarting into it now.");
    shared.emit(text.clone());
    tell(shared, |known| {
        known.ready = false;
        known.text = text;
    });
    let shared = shared.clone();
    tokio::spawn(async move {
        // Long enough for the open pages to hear of it.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let restart = ["restart", "--no-block", UNIT];
        if let Err(e) = system::output("systemctl", &restart).await {
            tell(&shared, |known| {
                known.text =
                    format!("The new version is installed, but Beacon could not restart: {e}");
            });
        }
    });
    Ok(())
}

/// Looks once a day, when this is an installed Beacon.
pub async fn check_loop(shared: Arc<Shared>) {
    if shared.system.is_demo() || shared.updates.cannot.is_some() {
        return;
    }
    tokio::time::sleep(FIRST).await;
    loop {
        look(&shared).await;
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ASSET: &str = "beacon-linux-amd64.tar.gz";

    fn release(tag: &str, prerelease: bool, draft: bool) -> Value {
        json!({
            "tag_name": tag, "prerelease": prerelease, "draft": draft,
            "assets": [
                { "name": ASSET, "browser_download_url": format!("https://x/{tag}/{ASSET}") },
                { "name": format!("{ASSET}.sha256"), "browser_download_url": format!("https://x/{tag}/{ASSET}.sha256") },
            ],
        })
    }

    #[test]
    fn the_newest_stable_release_above_this_one() {
        let list = json!([
            release("v0.9.0", true, false),
            release("v0.8.0", false, true),
            release("v0.3.0", false, false),
            release("v0.10.0-rc1", false, false),
            release("v0.4.1", false, false),
            release("v0.1.0", false, false),
        ]);
        let found = newest(&list, "0.1.0", ASSET).unwrap().unwrap();
        assert_eq!(found.version, "0.4.1");
        assert_eq!(found.tarball, format!("https://x/v0.4.1/{ASSET}"));
        assert_eq!(
            newest(&list, "0.4.1", ASSET).unwrap(),
            None,
            "nothing newer"
        );
        assert_eq!(
            newest(&list, "0.1.0", "other").unwrap(),
            None,
            "not for this machine"
        );
        assert!(newest(&json!({}), "0.1.0", ASSET).is_err());
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version("v0.10.0") > version("0.9.3"));
        for bad in ["1.2", "1.2.0-beta", "latest", "1.2.3.4", ""] {
            assert_eq!(version(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_checksum_is_the_first_word() {
        let sum = sha256_hex(b"beacon");
        let line = format!("{}  {ASSET}\n", sum.to_uppercase());
        assert_eq!(published_sum(line.as_bytes()), Some(sum));
        assert!(published_sum(b"").is_none() && published_sum(b"abc  x").is_none());
        assert!(published_sum(&[b'g'; 64]).is_none());
    }

    /// A folder with an installed Beacon and a release packed in `update/`,
    /// whose `beacond` is a script that says `says`.
    fn machine(name: &str, says: &str, link: bool) -> (PathBuf, Staged) {
        let dir = std::env::temp_dir().join(format!("beacon-update-{name}-{}", std::process::id()));
        remove(&dir);
        let make = |path: &str, text: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        make("bin/beacond", "old");
        make("share/web/index.html", "old");
        make("share/web/gone.js", "old");
        make("new/beacon/beacond", &format!("#!/bin/sh\necho '{says}'\n"));
        make("new/beacon/web/index.html", "new");
        make("new/beacon/web/pkg/a.js", "new");
        if link {
            std::os::unix::fs::symlink("index.html", dir.join("new/beacon/web/link")).unwrap();
        }
        let folder = dir.join("update");
        private_folder(&folder).unwrap();
        run(Command::new("tar")
            .arg("-czf")
            .arg(tarball(&folder))
            .arg("-C")
            .arg(dir.join("new"))
            .arg("beacon"))
        .unwrap();
        let sum = sha256_hex(&std::fs::read(tarball(&folder)).unwrap());
        let version = "0.2.0".to_owned();
        (dir, Staged { version, sum })
    }

    fn install_in(dir: &Path, staged: &Staged) -> Result<(), String> {
        install(
            &dir.join("update"),
            staged,
            &dir.join("bin/beacond"),
            &dir.join("share/web"),
        )
    }

    fn names(dir: PathBuf) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn an_update_replaces_the_server_and_the_page_and_keeps_the_old_ones() {
        let (dir, staged) = machine("good", "beacond 0.2.0", false);
        let read = |path: &str| std::fs::read_to_string(dir.join(path)).unwrap();
        install_in(&dir, &staged).unwrap();
        assert!(read("bin/beacond").contains("0.2.0"));
        assert_eq!(read("bin/beacond.prev"), "old");
        assert_eq!(read("share/web/index.html"), "new");
        assert_eq!(read("share/web/pkg/a.js"), "new");
        assert!(!dir.join("share/web/gone.js").exists());
        assert_eq!(read("share/web.prev/gone.js"), "old");
        // And again, over the copies that were kept.
        install_in(&dir, &staged).unwrap();
        assert!(read("bin/beacond.prev").contains("0.2.0"));
        // Nothing is left lying about.
        assert_eq!(names(dir.join("bin")), ["beacond", "beacond.prev"]);
        assert_eq!(names(dir.join("share")), ["web", "web.prev"]);
        assert_eq!(names(dir.join("update")), ["beacon.tar.gz"]);
        remove(&dir);
    }

    #[test]
    fn a_release_that_is_not_right_changes_nothing() {
        for (name, says, link, why) in [
            ("other", "beacond 0.3.0", false, "beacond 0.3.0"),
            ("link", "beacond 0.2.0", true, "plain files"),
            ("changed", "beacond 0.2.0", false, "gone or changed"),
        ] {
            let (dir, mut staged) = machine(name, says, link);
            if name == "changed" {
                staged.sum = sha256_hex(b"something else");
            }
            let error = install_in(&dir, &staged).unwrap_err();
            assert!(error.contains(why), "{name}: {error}");
            assert_eq!(names(dir.join("bin")), ["beacond"], "{name}");
            assert_eq!(names(dir.join("share")), ["web"], "{name}");
            assert_eq!(
                std::fs::read_to_string(dir.join("bin/beacond")).unwrap(),
                "old"
            );
            remove(&dir);
        }
    }
}
