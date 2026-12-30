//! Download a release from our GitHub page. Only runs when the player asks for it: first `look_up` (what is there:
//! name, date, size, SHA-256), then `download` (the file, checked against that size and hash before it gets its name).
//!
//! The transfer is done by the curl.exe that is part of Windows. Redirects are not left to curl: every address is
//! checked here first (https, GitHub's own hosts).
use crate::error::{Error, Result};
use crate::hashing::{hash_file, sha256_bytes};
use crate::log::AppDirs;
use crate::packs::{self, PackOffer};
use crate::{paths, runtime, space};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const REPO: &str = "janblade/OptiScaler-F5-DLSSNR-Multipass";
/// A release is about 200 MB.
/// GitHub's own limit for one file.
const MAX_ZIP: u64 = 2 << 30;
const MAX_ANSWER: u64 = 4 << 20;
const MAX_REDIRECTS: usize = 5;

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Latest,
    Nightly,
    /// The Neural Rendering files: fixed versions from a built-in list, never looked up.
    #[serde(skip_deserializing)]
    Runtime,
}

impl Channel {
    pub(crate) fn dir(self) -> &'static str {
        match self {
            Channel::Latest => "latest",
            Channel::Nightly => "nightly",
            Channel::Runtime => "runtimes",
        }
    }
    fn api(self) -> Result<String> {
        match self {
            Channel::Latest => Ok(format!("https://api.github.com/repos/{}/releases/latest", REPO)),
            Channel::Nightly => Ok(format!("https://api.github.com/repos/{}/releases/tags/nightly", REPO)),
            Channel::Runtime => Err(Error::Plan("these files are not looked up".into())),
        }
    }
}

/// A release zip that can be downloaded.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub channel: Channel,
    pub name: String,
    /// "2026-12-18"
    pub date: String,
    pub size: u64,
    pub sha256: String,
    pub url: String,
    /// Where it is on this PC, if it was downloaded before and is still whole.
    pub file: Option<String>,
    /// The release's optional packs.
    pub packs: Vec<PackOffer>,
}

#[derive(Deserialize)]
struct ApiRelease {
    #[serde(default)]
    published_at: Option<String>,
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
    browser_download_url: String,
}

/// Find the release zip in GitHub's answer. The optional packs and the setup beside it are never taken.
pub fn read_offer(channel: Channel, json: &[u8]) -> Result<Offer> {
    let bad = |why: &str| Error::Plan(format!("The release on GitHub cannot be used: {}.", why));
    let r: ApiRelease = serde_json::from_slice(json).map_err(|_| bad("its description could not be read"))?;
    let mut zips = r.assets.into_iter().filter(|a| {
        let l = a.name.to_ascii_lowercase();
        l.ends_with(".zip") && !l.starts_with("optional") && l.contains("optiscaler") && !l.contains("setup")
    });
    let a = match (zips.next(), zips.next()) {
        (Some(a), None) => a,
        (None, _) => return Err(bad("it has no release zip. It may be in the middle of being published; try again in a few minutes")),
        _ => return Err(bad("it has more than one release zip")),
    };
    let name = paths::check_file_name(&a.name)?;
    let sha256 = checked(&a, MAX_ZIP).map_err(bad)?;
    let date = r.published_at.unwrap_or_default().chars().take(10).collect();
    Ok(Offer { channel, name, date, size: a.size, sha256, url: a.browser_download_url, file: None, packs: Vec::new() })
}

/// The asset's SHA-256, if it can be downloaded and checked: it has a hash and a size that makes sense, and it is on
/// our page.
fn checked(a: &ApiAsset, max: u64) -> std::result::Result<String, &'static str> {
    let sha256 = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).unwrap_or_default().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("it has no SHA-256 to check the download with");
    }
    if a.size == 0 || a.size > max {
        return Err("the size of its zip makes no sense");
    }
    if !a.browser_download_url.starts_with(&format!("https://github.com/{}/releases/download/", REPO)) {
        return Err("its zip is not on our GitHub page");
    }
    Ok(sha256)
}

/// Where the release's list of packs is, with its size and SHA-256. None if it has none that can be checked.
pub fn list_asset(json: &[u8]) -> Option<(String, u64, String)> {
    let r: ApiRelease = serde_json::from_slice(json).ok()?;
    let a = r.assets.into_iter().find(|a| a.name == packs::LIST)?;
    let sha256 = checked(&a, packs::MAX_LIST).ok()?;
    Some((a.browser_download_url, a.size, sha256))
}

/// The packs on offer: the release's list joined with its zips. A list that is not the one GitHub names, or cannot be
/// read, gives none; a pack whose zip is missing or cannot be checked is not offered. `card` is the PC's RTX
/// generation.
pub fn read_packs(json: &[u8], list: &[u8], card: Option<u32>) -> Vec<PackOffer> {
    let Some((_, size, sha256)) = list_asset(json) else { return Vec::new() };
    if list.len() as u64 != size || sha256_bytes(list) != sha256 {
        return Vec::new();
    }
    let (Ok(release), Ok(list)) = (serde_json::from_slice::<ApiRelease>(json), packs::parse(list)) else { return Vec::new() };
    list.into_iter()
        .filter_map(|p| {
            // a set that is in the release already is only worth a tick if it needs files
            let (zip, size, sha256, url) = match p.kind {
                packs::Kind::Builtin if p.nvfp4.is_empty() => return None,
                packs::Kind::Builtin => Default::default(),
                _ => {
                    let zip = p.zip.clone()?;
                    let a = release.assets.iter().find(|a| a.name == zip)?;
                    (zip, a.size, checked(a, MAX_ZIP).ok()?, a.browser_download_url.clone())
                }
            };
            let blocked = packs::unsuited(&p.series, card);
            Some(PackOffer {
                id: p.id, kind: p.kind, name: p.name, about: p.about, unpacked: p.unpacked, zip, size, sha256, url,
                nvfp4: p.nvfp4, blocked, downloaded: false,
            })
        })
        .collect()
}

/// Ask GitHub what is there now. `progress` returns false to stop.
pub fn look_up(app: &AppDirs, channel: Channel, progress: &mut dyn FnMut(u64) -> bool) -> Result<Offer> {
    let api = channel.api()?;
    let dir = app.downloads().join(channel.dir());
    fs::create_dir_all(&dir).map_err(|e| Error::io("create download folder", &dir, e))?;
    let answer = dir.join("release.json.part");
    let res = get(&api, &answer, MAX_ANSWER, github, progress)
        .and_then(|_| fs::read(&answer).map_err(|e| Error::io("read", &answer, e)));
    let _ = fs::remove_file(&answer);
    let json = res?;
    let mut offer = read_offer(channel, &json)?;
    let have = dir.join(&offer.name);
    if is_whole(&have, offer.size, &offer.sha256) {
        offer.file = Some(have.display().to_string());
    }
    if let Some((url, size, _)) = list_asset(&json) {
        let list = fetch_list(&dir.join("packs.json.part"), &url, size, github, LIST_LIMIT, progress);
        add_packs(&mut offer, &json, list, runtime::gpu_series())?;
    }
    for p in &mut offer.packs {
        // by size only: the hash is checked before the pack is used
        p.downloaded = have_pack(app, channel, p);
    }
    Ok(offer)
}

/// How long the list of extras may hold the release back.
const LIST_LIMIT: Duration = Duration::from_secs(10);

/// Get the (small) list of packs, giving up after `limit`.
#[doc(hidden)]
pub fn fetch_list(part: &Path, url: &str, size: u64, allowed: fn(&str) -> bool, limit: Duration, progress: &mut dyn FnMut(u64) -> bool) -> Result<Vec<u8>> {
    let until = Instant::now() + limit;
    let mut late = false;
    let res = get(url, part, size, allowed, &mut |n| {
        late = Instant::now() >= until;
        !late && progress(n)
    })
    .and_then(|_| fs::read(part).map_err(|e| Error::io("read", part, e)));
    let _ = fs::remove_file(part);
    if late {
        return Err(Error::Plan("the list of extras took too long".into()));
    }
    res
}

/// The extras are extra: whatever goes wrong with their list, the release is still offered. Only Cancel stops.
#[doc(hidden)]
pub fn add_packs(offer: &mut Offer, json: &[u8], list: Result<Vec<u8>>, card: Option<u32>) -> Result<()> {
    match list {
        Ok(list) => offer.packs = read_packs(json, &list, card),
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(_) => {}
    }
    Ok(())
}

/// Where the offered release zip is (to be) kept.
pub fn release_file(app: &AppDirs, offer: &Offer) -> PathBuf {
    app.downloads().join(offer.channel.dir()).join(&offer.name)
}

/// Where a pack's zip is kept: its own folder per channel and pack, so one channel's clean-up never takes the
/// other's.
pub fn pack_file(app: &AppDirs, channel: Channel, p: &PackOffer) -> Result<PathBuf> {
    let id = paths::check_file_name(&p.id)?;
    Ok(app.downloads().join(channel.dir()).join("packs").join(id).join(paths::check_file_name(&p.zip)?))
}

/// Downloaded before? Only the size is looked at; the hash is checked when the pack is unpacked.
pub fn have_pack(app: &AppDirs, channel: Channel, p: &PackOffer) -> bool {
    p.kind == packs::Kind::Builtin || pack_file(app, channel, p).is_ok_and(|f| fs::metadata(f).is_ok_and(|m| m.is_file() && m.len() == p.size))
}

/// Fetch a pack's zip, checked like the release zip. A built-in set has none.
pub fn download_pack(app: &AppDirs, channel: Channel, p: &PackOffer, progress: &mut dyn FnMut(u64) -> bool) -> Result<PathBuf> {
    download_pack_from(app, channel, p, github, progress)
}

#[doc(hidden)] // tests use a local server
pub fn download_pack_from(app: &AppDirs, channel: Channel, p: &PackOffer, allowed: fn(&str) -> bool, progress: &mut dyn FnMut(u64) -> bool) -> Result<PathBuf> {
    if p.kind == packs::Kind::Builtin {
        return Ok(PathBuf::new());
    }
    let to = pack_file(app, channel, p)?;
    save_resumable(&to, p.size, &p.sha256, &p.url, true, allowed, progress)?;
    Ok(to)
}

/// Fetch the offered zip. `progress` gets the bytes so far and returns false to stop.
pub fn download(app: &AppDirs, offer: &Offer, progress: &mut dyn FnMut(u64) -> bool) -> Result<PathBuf> {
    download_from(app, offer, github, progress)
}

#[doc(hidden)] // tests use a local server
pub fn download_from(app: &AppDirs, offer: &Offer, allowed: fn(&str) -> bool, progress: &mut dyn FnMut(u64) -> bool) -> Result<PathBuf> {
    let to = app.downloads().join(offer.channel.dir()).join(paths::check_file_name(&offer.name)?);
    // players go back and forth between the Neural Rendering files
    save(&to, offer.size, &offer.sha256, &offer.url, offer.channel != Channel::Runtime, allowed, progress)?;
    Ok(to)
}

/// Download `url` to `to` unless the right file is there. With `keep_one` other zips in that folder go.
fn save(to: &Path, size: u64, sha256: &str, url: &str, keep_one: bool, allowed: fn(&str) -> bool, progress: &mut dyn FnMut(u64) -> bool) -> Result<()> {
    let dir = to.parent().ok_or_else(|| Error::Plan("the download has no folder".into()))?;
    if whole(to, size, sha256)? {
        return Ok(());
    }
    space::need(dir, size)?;
    fs::create_dir_all(dir).map_err(|e| Error::io("create download folder", dir, e))?;
    // A download of a setup that was killed may still be writing: never share a name with it. Finished leftovers go.
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().ends_with(".part") {
            let _ = fs::remove_file(e.path());
        }
    }
    let part = dir.join(format!("download-{}.part", std::process::id()));
    let res = get(url, &part, size, allowed, progress).and_then(|_| {
        if !is_whole(&part, size, sha256) {
            return Err(Error::Plan("The download is damaged: it is not the file GitHub lists. Try again.".into()));
        }
        let _ = fs::remove_file(to);
        paths::retry(|| fs::rename(&part, to)).map_err(|e| Error::io("save the download", to, e))
    });
    if res.is_err() {
        let _ = fs::remove_file(&part);
    }
    res?;
    if keep_one {
        drop_older_zips(dir, to);
    }
    Ok(())
}

// One zip per channel (or per pack of a channel) is kept; the one before it goes.
fn drop_older_zips(dir: &Path, keep: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e.file_name().to_string_lossy().to_ascii_lowercase().ends_with(".zip") && e.path() != keep;
        if old && e.file_type().map_or(false, |t| t.is_file()) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Like `save`, for the big ones: what came so far stays under the expected hash, and the next try goes on from there.
pub(crate) fn save_resumable(to: &Path, size: u64, sha256: &str, url: &str, keep_one: bool, allowed: fn(&str) -> bool, progress: &mut dyn FnMut(u64) -> bool) -> Result<()> {
    let dir = to.parent().ok_or_else(|| Error::Plan("the download has no folder".into()))?;
    if whole(to, size, sha256)? {
        return Ok(());
    }
    let part = dir.join(format!("{}.part", sha256));
    space::need(dir, size.saturating_sub(length(&part)))?;
    fs::create_dir_all(dir).map_err(|e| Error::io("create download folder", dir, e))?;
    let busy = || Error::Plan("This file is being downloaded already, by another setup or one closed a moment ago. Wait a little and try again.".into());
    // Held while the part is written, so that no second setup writes it too.
    let lock_path = dir.join(format!("{}.lock", sha256));
    let lock = alone(&lock_path).map_err(|_| busy())?;
    if let Ok(m) = fs::symlink_metadata(&part) {
        if !m.is_file() || paths::is_reparse(&m) {
            return Err(Error::Plan(format!("{} is not a plain file. Move it away and try again.", part.display())));
        }
        alone(&part).map_err(|_| busy())?; // the download tool of a setup that was killed may still be at it
    }
    // parts of files GitHub no longer lists
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().ends_with(".part") && e.path() != part {
            let _ = fs::remove_file(e.path());
        }
    }
    if length(&part) > size {
        let _ = fs::remove_file(&part);
    }
    let got = if length(&part) == size { Ok(()) } else { get_into(url, &part, size, allowed, true, progress) };
    let got = got.map_err(|e| match e {
        Error::Plan(why) if length(&part) > 0 => Error::Plan(format!("{} The next try goes on where it stopped.", why)),
        e => e,
    });
    let res = got.and_then(|_| {
        if !whole(&part, size, sha256)? {
            let _ = fs::remove_file(&part);
            return Err(Error::Plan("The download is damaged: it is not the file that was expected. It was deleted; try again.".into()));
        }
        let _ = fs::remove_file(to);
        paths::retry(|| fs::rename(&part, to)).map_err(|e| Error::io("save the download", to, e))
    });
    drop(lock);
    let _ = fs::remove_file(&lock_path);
    res?;
    if keep_one {
        drop_older_zips(dir, to);
    }
    Ok(())
}

fn length(p: &Path) -> u64 {
    fs::metadata(p).map_or(0, |m| m.len())
}

/// Open a file (making it if need be) that nothing else has open.
fn alone(p: &Path) -> std::io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0);
    }
    o.open(p)
}

/// Is `p` the file with this size and hash? An error means it is there but cannot be read now (a scanner or another
/// program holds it): that is not a damaged download, and it must not be deleted.
pub(crate) fn whole(p: &Path, size: u64, sha256: &str) -> Result<bool> {
    let in_use = || Error::Plan(format!("{} is in use or cannot be read right now. Close whatever uses it and try again.", p.display()));
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_file() && m.len() == size => hash_file(p).map(|h| h.0 == sha256).map_err(|_| in_use()),
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(in_use()),
    }
}

fn is_whole(p: &Path, size: u64, sha256: &str) -> bool {
    whole(p, size, sha256).unwrap_or(false)
}

/// https, and a host GitHub serves releases from.
pub fn github(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let plain = host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    plain && (host == "github.com" || host == "api.github.com" || host.ends_with(".githubusercontent.com"))
}

fn get(url: &str, to: &Path, max: u64, allowed: fn(&str) -> bool, progress: &mut dyn FnMut(u64) -> bool) -> Result<()> {
    get_into(url, to, max, allowed, false, progress)
}

/// With `keep` what `to` holds is the start of the file: ask for the rest, and leave what came if it breaks off.
fn get_into(url: &str, to: &Path, max: u64, allowed: fn(&str) -> bool, keep: bool, progress: &mut dyn FnMut(u64) -> bool) -> Result<()> {
    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        if !allowed(&url) {
            return Err(Error::Plan(format!("The download was sent to an address that is not GitHub's, so it was stopped: {}", url.chars().take(120).collect::<String>())));
        }
        let from = if keep { length(to) } else { 0 };
        let (code, next) = one_request(&url, to, max, keep.then_some(from), progress)?;
        if keep && !matches!(code, 200 | 206) {
            // what came with an answer like this is not part of the file
            if from == 0 {
                let _ = fs::remove_file(to);
            } else if length(to) > from {
                let _ = fs::OpenOptions::new().write(true).open(to).and_then(|f| f.set_len(from));
            }
        }
        match code {
            200 if from == 0 => return Ok(()),
            206 if from > 0 => return Ok(()),
            // the server does not give a part: take the whole file again
            200 | 416 if from > 0 => {
                let _ = fs::remove_file(to);
            }
            301 | 302 | 303 | 307 | 308 if !next.is_empty() => url = next,
            403 | 429 => return Err(Error::Plan("GitHub answers too many requests from this network right now. Try again in an hour, or download the zip in a browser and choose it here.".into())),
            404 => return Err(Error::Plan("This release is not on GitHub any more. It may just have been replaced by a newer one; check again.".into())),
            _ => return Err(Error::Plan(format!("GitHub answered with error {}. Try again later, or download the zip in a browser and choose it here.", code))),
        }
    }
    Err(Error::Plan("The download address leads in circles.".into()))
}

/// One request without following redirects: the status and where it points to. `resume` = Some keeps `to` and asks
/// for what comes after that many bytes.
fn one_request(url: &str, to: &Path, max: u64, resume: Option<u64>, progress: &mut dyn FnMut(u64) -> bool) -> Result<(u32, String)> {
    let discard = || {
        if resume.is_none() {
            let _ = fs::remove_file(to);
        }
    };
    discard();
    // curl 8 ends with an error and says no address when a range request is answered otherwise: read the headers then
    let headers = to.with_extension("headers");
    let from = resume.filter(|&n| n > 0);
    let windows = std::env::var_os("SystemRoot").ok_or_else(|| Error::Plan("The Windows folder was not found.".into()))?;
    let mut cmd = Command::new(PathBuf::from(windows).join("System32").join("curl.exe"));
    // -q first: no settings from a .curlrc; -g: the address is taken as it is
    cmd.args(["-q", "-g", "-s", "--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "30", "-A", "OptiScaler-F5-Setup"])
        .args(["--max-filesize", &max.to_string(), "-w", "%{http_code} %{redirect_url}", "-o"])
        .arg(to)
        .args(["--url", url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(n) = from {
        cmd.args(["-C", &n.to_string(), "-D"]).arg(&headers);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let mut child = cmd
        .spawn()
        .map_err(|_| Error::Plan("Windows' own download tool (curl.exe) is not on this PC. Download the zip in a browser and choose it here.".into()))?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => return Err(Error::io("wait for the download", to, e)),
        }
        let len = fs::metadata(to).map_or(0, |m| m.len());
        let too_large = len > max;
        if too_large || !progress(len) {
            let _ = child.kill();
            let _ = child.wait();
            if too_large {
                let _ = fs::remove_file(to);
            }
            discard();
            let _ = fs::remove_file(&headers);
            return Err(if too_large { Error::Plan("The download is larger than GitHub lists, so it was stopped.".into()) } else { Error::Cancelled });
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut out = String::new();
    if let Some(mut s) = child.stdout.take() {
        let _ = s.read_to_string(&mut out);
    }
    let answered = from.and_then(|_| fs::read_to_string(&headers).ok());
    let _ = fs::remove_file(&headers);
    if let (Some(33), Some(text)) = (status.code(), &answered) {
        return Ok(status_and_location(text));
    }
    if !status.success() {
        discard();
        return Err(Error::Plan(match status.code() {
            Some(5 | 6 | 7) => "GitHub could not be reached. Check the internet connection and try again.".into(),
            Some(18) if resume.is_some() => "The connection broke off. Try again.".into(),
            Some(23) => "The download could not be saved. Is there enough free space on the drive?".into(),
            Some(28) => "The download stopped moving and was ended. Try again.".into(),
            Some(35 | 51 | 58 | 60) => "The secure connection to GitHub failed. Check the date and time of this PC, and any program that inspects web traffic.".into(),
            Some(63) => "The download is larger than GitHub lists, so it was stopped.".into(),
            c => format!("The download failed (curl error {}). Try again, or download the zip in a browser and choose it here.", c.unwrap_or(-1)),
        }));
    }
    let (code, next) = out.split_once(' ').unwrap_or((out.as_str(), ""));
    Ok((code.trim().parse().unwrap_or(0), next.trim().to_string()))
}

fn status_and_location(headers: &str) -> (u32, String) {
    let mut out = (0, String::new());
    for line in headers.lines() {
        if let Some(rest) = line.strip_prefix("HTTP/") {
            out = (rest.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0), String::new());
        } else if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("location") {
                out.1 = value.trim().to_string();
            }
        }
    }
    out
}
