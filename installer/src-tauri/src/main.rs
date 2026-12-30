// OptiScaler-F5 Setup: the Tauri shell. All logic is in f5setup-core; this file only wires commands to it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use f5setup_core::change;
use f5setup_core::mapping::{self, Mapped};
use f5setup_core::nvfp4;
use f5setup_core::packs;
use f5setup_core::registry::{self, InstallRecord};
use f5setup_core::*;
use serde::Serialize;
use tauri::{Emitter, Manager};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// A plan the player is looking at, with the unpacked files it will use.
struct Pending {
    plan: Plan,
    staged: StagedPackage,
    /// What the plan was built from, so a changed choice for an existing file rebuilds it without unpacking again.
    exe: PathBuf,
    proxy: String,
    release: String,
    release_sha256: Option<String>,
    preset: String,
    addons: Vec<String>,
}

impl Pending {
    /// The change list for these choices, with the preset's own warnings.
    fn build(exe: &Path, staged: &StagedPackage, proxy: &str, release: &str, preset: &str, addons: &[String], choices: &HashMap<String, Choice>) -> Result<Plan> {
        let ini = settings::preset_settings(preset, addons)?;
        let mut plan = Plan::build_with(exe, staged, proxy, &ini, release, choices)?;
        let brings: &[&str] = if staged.find(mapping::RUNTIME_SOURCE).is_some() { &[runtime::FILE] } else { &[] };
        plan.warnings.extend(settings::install_warnings(&plan.game_dir, preset, addons, proxy, brings)?);
        Ok(plan)
    }
}

/// A change list the player is looking at: an update, or Extras.
struct PendingUpdate {
    manifest: PathBuf,
    staged: StagedPackage,
    what: What,
    choices: HashMap<String, Choice>,
}

enum What {
    Update { release: String, sha256: String },
    Extras(change::Extras),
}

impl PendingUpdate {
    fn preview(&self, choices: &HashMap<String, Choice>) -> Result<change::Preview> {
        match &self.what {
            What::Update { release, sha256 } => change::preview(&self.manifest, &self.staged, &change::Target { release, sha256: Some(sha256) }, choices),
            What::Extras(ask) => change::extras_preview(&self.manifest, &self.staged, ask, choices),
        }
    }
    fn apply(&self, app: &AppDirs, token: &str, log: &Logger, progress: &mut dyn FnMut(&Progress)) -> Result<Option<String>> {
        match &self.what {
            What::Update { release, sha256 } => {
                change::apply(&self.manifest, app, &self.staged, &change::Target { release, sha256: Some(sha256) }, &self.choices, token, log, progress)
            }
            What::Extras(ask) => change::extras_apply(&self.manifest, app, &self.staged, ask, &self.choices, token, log, progress),
        }
    }
}

struct State {
    pending: Mutex<Option<Pending>>,
    update: Mutex<Option<PendingUpdate>>,
    /// One log file per app session; "Open log" opens this one.
    log: Logger,
    busy: AtomicBool,
    /// What GitHub offered last per channel. The window only names a channel, never an address.
    offers: Mutex<Vec<fetch::Offer>>,
    stop_download: AtomicBool,
    /// Held while the setup runs, so a second one can tell. None = this is the second one: it stays "busy" and does nothing.
    only: Option<std::fs::File>,
}

/// One job at a time: held while a command reads or changes a game folder.
struct Busy<'a>(&'a AtomicBool);

impl<'a> Busy<'a> {
    fn take(state: &'a State) -> Res<Busy<'a>> {
        if state.busy.swap(true, Ordering::SeqCst) {
            return Err(ui_error("busy", "The setup is still working on the last step. Wait until it is done."));
        }
        Ok(Busy(&state.busy))
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn ui_error(code: &str, message: &str) -> UiError {
    UiError { code: code.into(), message: message.into(), manifest_path: None }
}

/// What the UI receives for a failure: a stable code (the UI never parses messages), the plain sentence, and
/// for an existing install the path of its record.
#[derive(Serialize)]
struct UiError {
    code: String,
    message: String,
    manifest_path: Option<String>,
}

impl From<Error> for UiError {
    fn from(e: Error) -> Self {
        let manifest_path = match &e {
            Error::AlreadyInstalled { manifest_path } => Some(manifest_path.clone()),
            _ => None,
        };
        UiError { code: e.code().to_string(), message: e.to_string(), manifest_path }
    }
}

type Res<T> = std::result::Result<T, UiError>;

fn dirs() -> Res<AppDirs> {
    AppDirs::from_env().map_err(UiError::from)
}

fn join_err(e: tauri::Error) -> UiError {
    UiError { code: "error".into(), message: e.to_string(), manifest_path: None }
}

fn discard(p: Pending) {
    let _ = std::fs::remove_dir_all(&p.staged.root);
}

fn clear_pending(state: &State) {
    if let Some(p) = state.pending.lock().unwrap().take() {
        discard(p);
    }
    if let Some(u) = state.update.lock().unwrap().take() {
        let _ = std::fs::remove_dir_all(&u.staged.root);
    }
}

/// A new folder to unpack a release into.
fn staging_dir(app: &AppDirs) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    app.staging().join(format!("s{}", stamp))
}

#[derive(Serialize)]
struct ProxyInfo {
    names: Vec<&'static str>,
    default: &'static str,
}

/// False if another setup window is open already.
#[tauri::command]
fn first_window(state: tauri::State<'_, State>) -> bool {
    state.only.is_some()
}

#[tauri::command]
fn proxy_names() -> ProxyInfo {
    ProxyInfo { names: mapping::PROXY_NAMES.to_vec(), default: mapping::DEFAULT_PROXY }
}

/// What the setup found beside itself at start (the release it shipped in, or why there is none).
#[tauri::command]
fn detect_release(state: tauri::State<'_, State>) -> release::Detected {
    let d = release::detect();
    state.log.line("RELEASE_FOLDER", &d.dir, &format!("{:?} {}", d.kind, d.version));
    d
}

/// Ask GitHub for the newest zip of a channel (the player chose it as the source). Downloads nothing yet.
#[tauri::command]
async fn look_up_release(handle: tauri::AppHandle, state: tauri::State<'_, State>, channel: fetch::Channel) -> Res<fetch::Offer> {
    let _busy = Busy::take(&state)?;
    let app = dirs()?;
    state.stop_download.store(false, Ordering::SeqCst);
    let res = tauri::async_runtime::spawn_blocking(move || {
        let state: tauri::State<'_, State> = handle.state();
        fetch::look_up(&app, channel, &mut |_| !state.stop_download.load(Ordering::SeqCst))
    })
    .await
    .map_err(join_err)?;
    match &res {
        Ok(o) => {
            state.log.line("LOOK_UP", &o.url, &format!("size={} sha256={}", o.size, o.sha256));
            let mut offers = state.offers.lock().unwrap();
            offers.retain(|x| x.channel != channel);
            offers.push(o.clone());
        }
        Err(e) => state.log.line("LOOK_UP_FAILED", &format!("{:?}", channel), &e.to_string()),
    }
    Ok(res?)
}

#[derive(Serialize, Clone)]
struct Bytes {
    done: u64,
    total: u64,
}

/// Download the zip `look_up_release` found. Returns the path of the checked file.
#[tauri::command]
async fn download_release(handle: tauri::AppHandle, state: tauri::State<'_, State>, channel: fetch::Channel) -> Res<String> {
    let _busy = Busy::take(&state)?;
    let offer = state.offers.lock().unwrap().iter().find(|o| o.channel == channel).cloned().ok_or_else(|| ui_error("error", "Look for the release first."))?;
    let app = dirs()?;
    state.stop_download.store(false, Ordering::SeqCst);
    state.log.line("DOWNLOAD", &offer.url, "");
    let res = tauri::async_runtime::spawn_blocking(move || {
        let state: tauri::State<'_, State> = handle.state();
        fetch::download(&app, &offer, &mut |done| {
            let _ = handle.emit("download", Bytes { done, total: offer.size });
            !state.stop_download.load(Ordering::SeqCst)
        })
    })
    .await
    .map_err(join_err)?;
    match &res {
        Ok(p) => state.log.line("DOWNLOADED", &p.display().to_string(), "size and SHA-256 match"),
        Err(e) => state.log.line("DOWNLOAD_FAILED", &format!("{:?}", channel), &e.to_string()),
    }
    Ok(res?.display().to_string())
}

/// A pack of the release `look_up_release` found.
fn offered_pack(state: &State, channel: fetch::Channel, id: &str) -> Res<packs::PackOffer> {
    let offers = state.offers.lock().unwrap();
    let pack = offers.iter().find(|o| o.channel == channel).and_then(|o| o.packs.iter().find(|p| p.id == id));
    pack.cloned().ok_or_else(|| ui_error("error", "That extra is not part of the release any more. Press Check again, or untick it and go on without it."))
}

/// Download one pack of the release. The window only names it.
#[tauri::command]
async fn download_pack(handle: tauri::AppHandle, state: tauri::State<'_, State>, channel: fetch::Channel, id: String) -> Res<()> {
    let _busy = Busy::take(&state)?;
    let pack = offered_pack(&state, channel, &id)?;
    let app = dirs()?;
    state.stop_download.store(false, Ordering::SeqCst);
    state.log.line("DOWNLOAD", &pack.url, "");
    let res = tauri::async_runtime::spawn_blocking(move || {
        let state: tauri::State<'_, State> = handle.state();
        fetch::download_pack(&app, channel, &pack, &mut |done| {
            let _ = handle.emit("download", Bytes { done, total: pack.size });
            !state.stop_download.load(Ordering::SeqCst)
        })
    })
    .await
    .map_err(join_err)?;
    match &res {
        Ok(p) => state.log.line("DOWNLOADED", &p.display().to_string(), "size and SHA-256 match"),
        Err(e) => state.log.line("DOWNLOAD_FAILED", &id, &e.to_string()),
    }
    res.map(|_| ()).map_err(UiError::from)
}

/// What the release's packs are for this game: which can be ticked, which are on this PC, and what the ticked ones
/// need of wilsjo2's files.
#[tauri::command]
async fn extras_status(state: tauri::State<'_, State>, channel: fetch::Channel, exe_path: String, ticked: Vec<String>) -> Res<packs::Status> {
    let app = dirs()?;
    let offered: Vec<_> = state.offers.lock().unwrap().iter().filter(|o| o.channel == channel).flat_map(|o| o.packs.clone()).collect();
    tauri::async_runtime::spawn_blocking(move || packs::status(&app, nvfp4::source(), channel, &offered, Path::new(&exe_path).parent(), &ticked))
        .await
        .map_err(join_err)
}

/// Download wilsjo2's nvfp4 files (our copy of his release).
#[tauri::command]
async fn download_nvfp4(handle: tauri::AppHandle, state: tauri::State<'_, State>) -> Res<()> {
    let _busy = Busy::take(&state)?;
    let src = nvfp4::source();
    let app = dirs()?;
    state.stop_download.store(false, Ordering::SeqCst);
    state.log.line("DOWNLOAD", &src.url, "");
    let res = tauri::async_runtime::spawn_blocking(move || {
        let state: tauri::State<'_, State> = handle.state();
        nvfp4::download(&app, src, fetch::github, &mut |done| {
            let _ = handle.emit("download", Bytes { done, total: src.ours.size });
            !state.stop_download.load(Ordering::SeqCst)
        })
    })
    .await
    .map_err(join_err)?;
    match &res {
        Ok(()) => state.log.line("DOWNLOADED", &src.ours.zip, "size and SHA-256 match"),
        Err(e) => state.log.line("DOWNLOAD_FAILED", &src.ours.zip, &e.to_string()),
    }
    res.map_err(UiError::from)
}

/// "I have the file": take wilsjo2's files from a zip on this PC.
#[tauri::command]
async fn import_nvfp4(state: tauri::State<'_, State>, path: String) -> Res<()> {
    let _busy = Busy::take(&state)?;
    let app = dirs()?;
    let from = PathBuf::from(&path);
    let res = tauri::async_runtime::spawn_blocking(move || nvfp4::import(&app, nvfp4::source(), &from)).await.map_err(join_err)?;
    state.log.line(if res.is_ok() { "IMPORTED" } else { "IMPORT_REFUSED" }, &path, &res.as_ref().err().map(|e| e.to_string()).unwrap_or_default());
    res.map_err(UiError::from)
}

#[derive(Serialize)]
struct RuntimeItem {
    #[serde(flatten)]
    item: &'static runtime::Runtime,
    downloaded: bool,
}

#[derive(Serialize)]
struct RuntimeInfo {
    items: Vec<RuntimeItem>,
    /// "RTX 30", or null if Windows lists no GeForce RTX card.
    card: Option<String>,
    recommended: Option<&'static str>,
}

/// The Neural Rendering files there are, and the one for this PC's card.
#[tauri::command]
async fn runtime_info() -> Res<RuntimeInfo> {
    let app = dirs()?;
    let series = runtime::gpu_series();
    Ok(RuntimeInfo {
        items: runtime::list().iter().map(|r| RuntimeItem { item: r, downloaded: runtime::have(&app, r) }).collect(),
        card: series.map(|s| format!("RTX {}", s)),
        recommended: runtime::recommended(series).map(|r| r.id.as_str()),
    })
}

/// Does this game have the file already?
#[tauri::command]
async fn runtime_found(exe_path: String) -> Res<bool> {
    tauri::async_runtime::spawn_blocking(move || runtime::found_for(Path::new(&exe_path))).await.map_err(join_err)
}

#[tauri::command]
async fn runtime_current(manifest_path: String) -> Res<runtime::Current> {
    tauri::async_runtime::spawn_blocking(move || runtime::current(Path::new(&manifest_path))).await.map_err(join_err)?.map_err(UiError::from)
}

#[tauri::command]
async fn download_runtime(handle: tauri::AppHandle, state: tauri::State<'_, State>, id: String) -> Res<()> {
    let _busy = Busy::take(&state)?;
    let r = runtime::by_id(&id)?;
    let app = dirs()?;
    state.stop_download.store(false, Ordering::SeqCst);
    state.log.line("DOWNLOAD", &r.url, "");
    let res = tauri::async_runtime::spawn_blocking(move || {
        let state: tauri::State<'_, State> = handle.state();
        runtime::download(&app, r, &mut |done| {
            let _ = handle.emit("download", Bytes { done, total: r.zip_size });
            !state.stop_download.load(Ordering::SeqCst)
        })
    })
    .await
    .map_err(join_err)?;
    match &res {
        Ok(()) => state.log.line("DOWNLOADED", &r.zip, "size and SHA-256 match"),
        Err(e) => state.log.line("DOWNLOAD_FAILED", &r.zip, &e.to_string()),
    }
    res.map_err(UiError::from)
}

/// Put a downloaded Neural Rendering file into a game that is set up.
#[tauri::command]
async fn set_runtime(state: tauri::State<'_, State>, manifest_path: String, id: String) -> Res<()> {
    let _busy = Busy::take(&state)?;
    let r = runtime::by_id(&id)?;
    let app = dirs()?;
    let log_path = state.log.path().map(|p| p.to_path_buf());
    tauri::async_runtime::spawn_blocking(move || runtime::change(Path::new(&manifest_path), &app, r, &Logger::at(log_path)))
        .await
        .map_err(join_err)?
        .map_err(UiError::from)
}

#[tauri::command]
fn cancel_download(state: tauri::State<'_, State>) {
    state.stop_download.store(true, Ordering::SeqCst);
}

/// Open the release (the folder the setup is in, or a zip the player chose), unpack what is needed, build the
/// change list. Nothing in the game folder changes.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn prepare(state: tauri::State<'_, State>, zip_path: Option<String>, exe_path: String, proxy: String, preset: String, addons: Vec<String>, runtime: Option<String>, channel: Option<fetch::Channel>, extras: Vec<String>) -> Res<Plan> {
    let _busy = Busy::take(&state)?;
    let choices: HashMap<String, Choice> = HashMap::new(); // defaults; the player changes them on the review screen
    clear_pending(&state);
    let app = dirs()?;
    let log = &state.log;
    // Kept in the record, to tell later that the game has this release already.
    let release_sha256 = channel.zip(zip_path.as_deref()).and_then(|(channel, zip)| {
        let offers = state.offers.lock().unwrap();
        offers.iter().find(|o| o.channel == channel && fetch::release_file(&app, o) == Path::new(zip)).map(|o| o.sha256.clone())
    });
    // Extras only go in with the release they were offered with.
    let mut picked = Vec::new();
    if let (Some(channel), false) = (channel, extras.is_empty()) {
        let release = state.offers.lock().unwrap().iter().find(|o| o.channel == channel).map(|o| fetch::release_file(&app, o));
        if release.as_deref() != zip_path.as_deref().map(Path::new) {
            return Err(ui_error("error", "The extras belong to another release than the one chosen. Press Check again, or untick them to go on without them."));
        }
        for id in &extras {
            picked.push((channel, offered_pack(&state, channel, id)?));
        }
    } else if !extras.is_empty() {
        return Err(ui_error("error", "Extras are only offered with Latest and Nightly."));
    }
    // The folder is always the one the running exe is in; the UI never passes a folder path.
    let zip_arg = zip_path.clone();
    let zip_path = zip_path.unwrap_or_else(|| "release folder".to_string());
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<Pending> {
        let (pkg, release) = match zip_arg {
            Some(zp) => {
                let name = Path::new(&zp).file_name().and_then(|n| n.to_str()).unwrap_or("release").to_string();
                (Package::open(Path::new(&zp))?, name)
            }
            None => {
                let d = release::detect();
                if d.kind != release::Kind::Release {
                    return Err(Error::Plan("There are no release files next to this setup.".into()));
                }
                let name = if d.version.is_empty() { "release folder".to_string() } else { d.version.clone() };
                let dir = release::release_dir(&d);
                release::refuse_game_folder(&dir, Path::new(&exe_path))?;
                (Package::open_folder(&dir)?, name)
            }
        };
        let proxy_name = mapping::check_proxy(&proxy)?.to_string();
        let staging = staging_dir(&app);
        // stage() removes its folder itself when it fails
        let mut staged = pkg.stage(&staging, |n| matches!(mapping::map_entry(n, &proxy_name), Mapped::Install(_)))?;
        if let Some(id) = &runtime {
            if let Err(e) = runtime::by_id(id).and_then(|r| runtime::add_to_stage(&app, r, &mut staged)) {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        }
        for (channel, pack) in &picked {
            if let Err(e) = packs::add_to_stage(&app, *channel, pack, &mut staged) {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        }
        let chosen: Vec<packs::PackOffer> = picked.iter().map(|p| p.1.clone()).collect();
        if let Err(e) = nvfp4::add_to_stage(&app, nvfp4::source(), &chosen, Path::new(&exe_path).parent(), &mut staged) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
        match Pending::build(Path::new(&exe_path), &staged, &proxy_name, &release, &preset, &addons, &choices) {
            Ok(plan) => Ok(Pending { plan, staged, exe: PathBuf::from(&exe_path), proxy: proxy_name.clone(), release, release_sha256: None, preset, addons }),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                Err(e)
            }
        }
    })
    .await
    .map_err(join_err)?;
    match result {
        Ok(mut p) => {
            p.plan.release_sha256 = release_sha256.clone();
            p.release_sha256 = release_sha256;
            log.line("PLAN", &p.plan.game_dir.display().to_string(), &format!("{} steps, release={}", p.plan.entries.len(), p.plan.release));
            let plan = p.plan.clone();
            // A second prepare may have finished meanwhile; its unpacked files must not leak.
            if let Some(old) = state.pending.lock().unwrap().replace(p) {
                discard(old);
            }
            Ok(plan)
        }
        Err(e) => {
            log.line("REFUSED", &zip_path, &e.to_string());
            Err(e.into())
        }
    }
}

/// The player changed what happens to an existing file: rebuild the change list from the files already unpacked.
#[tauri::command]
async fn replan(state: tauri::State<'_, State>, choices: HashMap<String, Choice>) -> Res<Plan> {
    let _busy = Busy::take(&state)?;
    let mut p = state.pending.lock().unwrap().take().ok_or_else(|| ui_error("error", "There is no change list. Start again."))?;
    let (p, res) = tauri::async_runtime::spawn_blocking(move || {
        let res = Pending::build(&p.exe, &p.staged, &p.proxy, &p.release, &p.preset, &p.addons, &choices);
        let res = res.map(|mut plan| {
            plan.release_sha256 = p.release_sha256.clone();
            p.plan = plan.clone();
            plan
        });
        (p, res)
    })
    .await
    .map_err(join_err)?;
    *state.pending.lock().unwrap() = Some(p); // after a failure the old change list still stands
    Ok(res?)
}

#[tauri::command]
async fn apply_prepared(handle: tauri::AppHandle, state: tauri::State<'_, State>) -> Res<Manifest> {
    let _busy = Busy::take(&state)?;
    let pending = state
        .pending
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| UiError { code: "error".into(), message: "There is no change list to apply. Start again.".into(), manifest_path: None })?;
    let app = dirs()?;
    let log = &state.log;
    let root = pending.staged.root.clone();
    let res = tauri::async_runtime::spawn_blocking({
        let log_path = log.path().map(|p| p.to_path_buf());
        move || -> Result<Manifest> {
            // The command's own Logger handle cannot cross the thread boundary; open the same session file.
            let l = Logger::at(log_path);
            let m = apply_progress(&pending.plan, &pending.staged, &app, &l, move |p| {
                let _ = handle.emit("progress", p);
            })?;
            let record = pending.plan.game_dir.join(MANIFEST_NAME);
            if let Err(e) = registry::set_preset(&app, &record.display().to_string(), &pending.preset) {
                l.line("REGISTRY_FAILED", "installs.json", &e.to_string());
            }
            Ok(m)
        }
    })
    .await
    .map_err(join_err)?;
    let _ = std::fs::remove_dir_all(&root);
    res.map_err(UiError::from)
}

#[derive(Serialize)]
struct UpdateCheck {
    /// The release in the game.
    installed: String,
    /// It is the offered one.
    same: bool,
    /// Some(true): the offered one is older.
    older: Option<bool>,
}

/// How the release `look_up_release` found compares with the one in the game.
#[tauri::command]
async fn update_check(state: tauri::State<'_, State>, manifest_path: String, channel: fetch::Channel) -> Res<UpdateCheck> {
    let offer = state.offers.lock().unwrap().iter().find(|o| o.channel == channel).cloned().ok_or_else(|| ui_error("error", "Look for the release first."))?;
    let path = PathBuf::from(&manifest_path);
    let installed = Manifest::load(&path)?.release;
    Ok(UpdateCheck { same: change::same_release(&path, &offer.name, &offer.sha256)?, older: change::older(&installed, &offer.name), installed })
}

/// Put a half-done update right: the old version comes back (or the finished one is tidied). None if there was none.
#[tauri::command]
async fn recover_update(state: tauri::State<'_, State>, manifest_path: String) -> Res<Option<change::Recovered>> {
    let _busy = Busy::take(&state)?;
    let app = dirs()?;
    let log_path = state.log.path().map(|p| p.to_path_buf());
    tauri::async_runtime::spawn_blocking(move || change::recover(Path::new(&manifest_path), &app, &Logger::at(log_path)))
        .await
        .map_err(join_err)?
        .map_err(UiError::from)
}

/// Unpack the downloaded release of `channel` and say what updating this game to it would change.
#[tauri::command]
async fn prepare_update(state: tauri::State<'_, State>, manifest_path: String, channel: fetch::Channel) -> Res<change::Preview> {
    let _busy = Busy::take(&state)?;
    clear_pending(&state);
    let offer = state.offers.lock().unwrap().iter().find(|o| o.channel == channel).cloned().ok_or_else(|| ui_error("error", "Look for the release first."))?;
    let app = dirs()?;
    let log_path = state.log.path().map(|p| p.to_path_buf());
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<(PendingUpdate, change::Preview)> {
        let manifest = PathBuf::from(&manifest_path);
        change::recover(&manifest, &app, &Logger::at(log_path))?;
        let proxy = Manifest::load(&manifest)?.proxy_name;
        let zip = fetch::release_file(&app, &offer);
        if !zip.is_file() {
            return Err(Error::Plan("The release is not downloaded yet.".into()));
        }
        let staging = staging_dir(&app);
        let staged = Package::open(&zip)?.stage(&staging, |n| matches!(mapping::map_entry(n, &proxy), Mapped::Install(_)))?;
        let what = What::Update { release: offer.name.clone(), sha256: offer.sha256.clone() };
        let update = PendingUpdate { manifest, staged, what, choices: HashMap::new() };
        match update.preview(&update.choices) {
            Ok(p) => Ok((update, p)),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                Err(e)
            }
        }
    })
    .await
    .map_err(join_err)?;
    let (update, preview) = result.map_err(|e| {
        state.log.line("REFUSED", "update", &e.to_string());
        UiError::from(e)
    })?;
    *state.update.lock().unwrap() = Some(update);
    Ok(preview)
}

/// The player changed what happens to a file that is not ours.
#[tauri::command]
async fn replan_update(state: tauri::State<'_, State>, choices: HashMap<String, Choice>) -> Res<change::Preview> {
    let _busy = Busy::take(&state)?;
    let mut u = state.update.lock().unwrap().take().ok_or_else(|| ui_error("error", "There is no change list. Start again."))?;
    let (u, res) = tauri::async_runtime::spawn_blocking(move || {
        let res = u.preview(&choices);
        if res.is_ok() {
            u.choices = choices;
        }
        (u, res)
    })
    .await
    .map_err(join_err)?;
    *state.update.lock().unwrap() = Some(u);
    Ok(res?)
}

/// Do the update that was shown. Returns a note if it is in but something could not be tidied.
#[tauri::command]
async fn apply_update(handle: tauri::AppHandle, state: tauri::State<'_, State>, token: String) -> Res<Option<String>> {
    let _busy = Busy::take(&state)?;
    let u = state.update.lock().unwrap().take().ok_or_else(|| ui_error("error", "There is no change list to apply. Start again."))?;
    let app = dirs()?;
    let log_path = state.log.path().map(|p| p.to_path_buf());
    let root = u.staged.root.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        u.apply(&app, &token, &Logger::at(log_path), &mut |p| {
            let _ = handle.emit("progress", p);
        })
    })
    .await
    .map_err(join_err)?;
    let _ = std::fs::remove_dir_all(&root);
    res.map_err(UiError::from)
}

#[derive(Serialize)]
struct InGame {
    id: String,
    name: String,
    kind: packs::Kind,
    /// The page offers another version of it.
    other: bool,
    /// A file of it is gone from the game.
    missing: bool,
}

#[derive(Serialize)]
struct ExtrasInfo {
    release: String,
    packs: Vec<InGame>,
    /// The game has an older release than the one these extras are made for.
    older_game: bool,
}

/// Which extras the game has. Without a channel (or without the network) only the game's record is read.
#[tauri::command]
async fn extras_info(state: tauri::State<'_, State>, manifest_path: String, channel: Option<fetch::Channel>) -> Res<ExtrasInfo> {
    let offer = channel.and_then(|c| state.offers.lock().unwrap().iter().find(|o| o.channel == c).cloned());
    let path = PathBuf::from(&manifest_path);
    tauri::async_runtime::spawn_blocking(move || -> Result<ExtrasInfo> {
        let m = Manifest::load(&path)?;
        let offered = offer.as_ref().map(|o| o.packs.as_slice()).unwrap_or_default();
        let game_dir = Manifest::game_dir_of(&path)?;
        let packs = packs::in_game(&m, &game_dir, offered)
            .into_iter()
            .map(|p| {
                let other = offered.iter().any(|o| o.id == p.id && o.kind != packs::Kind::Builtin && !o.sha256.eq_ignore_ascii_case(&p.sha256));
                let missing = packs::lacks_files(&m, &game_dir, &p);
                InGame { id: p.id, name: p.name, kind: p.kind, other, missing }
            })
            .collect();
        let older_game = offer.as_ref().is_some_and(|o| change::older(&o.name, &m.release) == Some(true));
        Ok(ExtrasInfo { release: m.release, packs, older_game })
    })
    .await
    .map_err(join_err)?
    .map_err(UiError::from)
}

/// Unpack the extras to add and say what the game would change. `add` also names a newer version of one that is in.
#[tauri::command]
async fn prepare_extras(state: tauri::State<'_, State>, manifest_path: String, channel: Option<fetch::Channel>, add: Vec<String>, remove: Vec<String>) -> Res<change::Preview> {
    let _busy = Busy::take(&state)?;
    clear_pending(&state);
    let offered: Vec<packs::PackOffer> = state.offers.lock().unwrap().iter().filter(|o| Some(o.channel) == channel).flat_map(|o| o.packs.clone()).collect();
    let mut picked = Vec::new();
    for id in &add {
        let channel = channel.ok_or_else(|| ui_error("error", "Look for the release first."))?;
        picked.push((channel, offered_pack(&state, channel, id)?));
    }
    let app = dirs()?;
    let log_path = state.log.path().map(|p| p.to_path_buf());
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<(PendingUpdate, change::Preview)> {
        let manifest = PathBuf::from(&manifest_path);
        change::recover(&manifest, &app, &Logger::at(log_path))?;
        let root = staging_dir(&app);
        std::fs::create_dir_all(&root).map_err(|e| Error::Plan(format!("Cannot make a folder to unpack into: {}", e)))?;
        let mut staged = StagedPackage { root: root.clone(), files: Vec::new(), skipped: Vec::new(), packs: Vec::new() };
        let listed = || -> Result<(change::Extras, change::Preview)> {
            for (channel, pack) in &picked {
                packs::add_to_stage(&app, *channel, pack, &mut staged)?;
            }
            let chosen: Vec<packs::PackOffer> = picked.iter().map(|p| p.1.clone()).collect();
            nvfp4::add_to_stage(&app, nvfp4::source(), &chosen, Some(&Manifest::game_dir_of(&manifest)?), &mut staged)?;
            let ask = change::Extras { offered, add, remove };
            let preview = change::extras_preview(&manifest, &staged, &ask, &HashMap::new())?;
            Ok((ask, preview))
        }();
        match listed {
            Ok((ask, preview)) => Ok((PendingUpdate { manifest, staged, what: What::Extras(ask), choices: HashMap::new() }, preview)),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&root);
                Err(e)
            }
        }
    })
    .await
    .map_err(join_err)?;
    let (update, preview) = result.map_err(|e| {
        state.log.line("REFUSED", "extras", &e.to_string());
        UiError::from(e)
    })?;
    *state.update.lock().unwrap() = Some(update);
    Ok(preview)
}

#[tauri::command]
fn cancel_prepared(state: tauri::State<'_, State>) {
    clear_pending(&state);
}

#[derive(Serialize)]
struct Listed {
    #[serde(flatten)]
    record: InstallRecord,
    state: &'static str,
}

#[tauri::command]
async fn list_installs() -> Res<Vec<Listed>> {
    let list = registry::list(&dirs()?)?;
    Ok(list.into_iter().map(|record| Listed { state: registry::state(&record), record }).collect())
}

/// Take a game off the list whose folder is gone.
#[tauri::command]
fn forget_install(manifest_path: String) -> Res<()> {
    registry::forget(&dirs()?, &manifest_path).map_err(UiError::from)
}

#[tauri::command]
async fn remove_check(manifest_path: String) -> Res<RemovePreview> {
    tauri::async_runtime::spawn_blocking(move || remove_preview(&PathBuf::from(manifest_path))).await.map_err(join_err)?.map_err(UiError::from)
}

#[tauri::command]
async fn remove_install(handle: tauri::AppHandle, state: tauri::State<'_, State>, manifest_path: String, decisions: HashMap<String, Decision>) -> Res<RemoveReport> {
    let _busy = Busy::take(&state)?;
    let app = dirs()?;
    let log_path = state.log.path().map(|p| p.to_path_buf());
    tauri::async_runtime::spawn_blocking(move || {
        remove_progress(&PathBuf::from(manifest_path), &app, &Logger::at(log_path), &decisions, &mut |p| {
            let _ = handle.emit("progress", p);
        })
    })
        .await
        .map_err(join_err)?
        .map_err(UiError::from)
}

#[tauri::command]
fn preset_rules() -> &'static rules::Presets {
    rules::presets()
}

#[derive(Serialize)]
struct ConfigureInfo {
    rules: rules::Configure,
    proxy: String,
    values: Vec<IniSetting>,
}

#[tauri::command]
async fn configure_info(manifest_path: String) -> Res<ConfigureInfo> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = Path::new(&manifest_path);
        let (proxy, values) = settings::current_values(path)?;
        let rules = settings::configure_for(&Manifest::game_dir_of(path)?, runtime::gpu_series());
        Ok(ConfigureInfo { rules, proxy, values })
    })
    .await
    .map_err(join_err)?
}

/// What a preset reset or a Configure save would change. Nothing on disk changes.
#[tauri::command]
async fn settings_preview(manifest_path: String, request: settings::Request) -> Res<settings::Preview> {
    let app = dirs()?;
    tauri::async_runtime::spawn_blocking(move || settings::preview(Path::new(&manifest_path), &app, settings::release_beside().as_deref(), &request))
        .await
        .map_err(join_err)?
        .map_err(UiError::from)
}

#[tauri::command]
async fn settings_commit(state: tauri::State<'_, State>, manifest_path: String, request: settings::Request, token: String) -> Res<settings::Preview> {
    let _busy = Busy::take(&state)?;
    let app = dirs()?;
    let log_path = state.log.path().map(|p| p.to_path_buf());
    tauri::async_runtime::spawn_blocking(move || {
        settings::commit(Path::new(&manifest_path), &app, settings::release_beside().as_deref(), &request, &token, &Logger::at(log_path))
    })
    .await
    .map_err(join_err)?
    .map_err(UiError::from)
}

/// Open this session's log in the player's default viewer.
#[tauri::command]
fn open_log(state: tauri::State<'_, State>) -> Res<String> {
    let path = state.log.path().ok_or_else(|| UiError { code: "error".into(), message: "no log".into(), manifest_path: None })?.to_path_buf();
    if !path.exists() {
        state.log.line("LOG", &path.display().to_string(), "opened by the player");
    }
    std::process::Command::new("explorer.exe")
        .arg(&path)
        .spawn()
        .map_err(|e| UiError { code: "error".into(), message: e.to_string(), manifest_path: None })?;
    Ok(path.display().to_string())
}

fn main() {
    let app = AppDirs::from_env().expect("no app data folder");
    let only = app.lock();
    if only.is_some() {
        // Unpacked releases of changes that were never applied (a closed window, a crash) are not kept.
        app.clear_staging();
    }
    let log = Logger::to_app_dir(&app);
    log.line("APP_START", env!("CARGO_PKG_VERSION"), "");
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(State { pending: Mutex::new(None), update: Mutex::new(None), log, busy: AtomicBool::new(only.is_none()), offers: Mutex::new(Vec::new()), stop_download: AtomicBool::new(false), only })
        .invoke_handler(tauri::generate_handler![
            first_window, proxy_names, detect_release, prepare, replan, apply_prepared, cancel_prepared, list_installs, forget_install, remove_check, remove_install, open_log,
            preset_rules, configure_info, settings_preview, settings_commit, look_up_release, download_release, cancel_download,
            runtime_info, runtime_found, runtime_current, download_runtime, set_runtime, download_pack, extras_status, download_nvfp4, import_nvfp4,
            update_check, recover_update, prepare_update, replan_update, apply_update, extras_info, prepare_extras
        ])
        .build(tauri::generate_context!())
        .expect("OptiScaler-F5 Setup could not start")
        .run(|app, event| {
            // A closed window ends a download too: without this, Windows' curl would go on alone.
            if let tauri::RunEvent::Exit = event {
                let state: tauri::State<'_, State> = app.state();
                state.stop_download.store(true, Ordering::SeqCst);
                for _ in 0..20 {
                    if state.only.is_none() || !state.busy.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        });
}
