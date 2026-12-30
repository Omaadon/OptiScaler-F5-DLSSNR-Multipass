//! What was done to a game folder. Written beside the exe as OptiScaler-F5.install.json.
use crate::error::{Error, Result};
use crate::packs::Kind;
use crate::{mapping, paths};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const MANIFEST_NAME: &str = "OptiScaler-F5.install.json";

/// Where replaced files go: `<game folder>/OptiScaler-F5 Backup/<YYYY-MM-DD_HHMMSS>/<same relative path>`. It sits at
/// the game root, not inside OptiScaler/, so deleting OptiScaler/ by hand does not lose the originals.
pub const BACKUP_DIR: &str = "OptiScaler-F5 Backup";

/// `YYYY-MM-DD_HHMMSS`, optionally followed by `_2`, `_3` ... when that folder name was taken.
pub fn backup_stamp_ok(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 17 || !(b[4] == b'-' && b[7] == b'-' && b[10] == b'_') {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(|c| c.is_ascii_digit());
    if !(digits(0..4) && digits(5..7) && digits(8..10) && digits(11..17)) {
        return false;
    }
    b.len() == 17 || (b[17] == b'_' && b.len() <= 21 && b.len() > 18 && digits(18..b.len()))
}

/// New-style backup path for `path` ("OptiScaler-F5 Backup/<stamp>/<path>")?
fn new_backup_ok(backup: &str, path: &str) -> bool {
    let Some(rest) = backup.get(..BACKUP_DIR.len() + 1).filter(|h| h[..BACKUP_DIR.len()].eq_ignore_ascii_case(BACKUP_DIR) && h.ends_with('/')).map(|_| &backup[BACKUP_DIR.len() + 1..]) else {
        return false;
    };
    match rest.split_once('/') {
        Some((stamp, tail)) => backup_stamp_ok(stamp) && tail.eq_ignore_ascii_case(path),
        None => false,
    }
}

/// One step of a plan, and (once done) one line of the manifest. Paths are relative to the game folder, `/` style.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    /// Put a file from the release zip in place. `source` is its path inside the zip.
    Add { path: String, sha256: String, size: u64, source: String },
    /// Move an existing file into the backup folder (older installs renamed it to `<name>.f5bak_<CRC32>` beside it;
    /// both forms are read). `sha256` / `crc32` are the file as found.
    Backup { path: String, backup_path: String, crc32: String, sha256: String },
    /// Set one ini value in a file we added. Hashes are of the whole file before and after.
    IniSet { path: String, section: String, key: String, value: String, before_sha256: String, after_sha256: String },
}

impl Entry {
    pub fn path(&self) -> &str {
        match self {
            Entry::Add { path, .. } | Entry::Backup { path, .. } | Entry::IniSet { path, .. } => path,
        }
    }

    /// Validate the entry (plans and manifests are not trusted): only paths the mapping could have produced,
    /// never the game exe or the manifest itself, backups named exactly `<path>.f5bak_<8 hex>`.
    pub fn check(&self, proxy: &str, exe: &str) -> Result<()> {
        let p = paths::check_rel(self.path())?;
        let bad = |why: &str| Error::BadPath { path: p.clone(), reason: why.to_string() };
        if !mapping::is_install_path(&p, proxy) {
            return Err(bad("not a place OptiScaler-F5 installs files"));
        }
        if p.eq_ignore_ascii_case(exe) || p.eq_ignore_ascii_case(MANIFEST_NAME) {
            return Err(bad("the game exe and the install record are never touched"));
        }
        match self {
            Entry::IniSet { .. } if !p.eq_ignore_ascii_case("OptiScaler.ini") => Err(bad("ini edits only apply to OptiScaler.ini")),
            Entry::Backup { backup_path, .. } => {
                let b = paths::check_rel(backup_path)?;
                let prefix = format!("{}.f5bak_", p);
                let crc = b.get(prefix.len()..).unwrap_or("");
                let ok = b.len() == prefix.len() + 8
                    && b[..prefix.len()].eq_ignore_ascii_case(&prefix)
                    && crc.chars().all(|c| c.is_ascii_digit() || ('A'..='F').contains(&c));
                if ok || new_backup_ok(&b, &p) { Ok(()) } else { Err(bad("backup path is not in the OptiScaler-F5 Backup folder")) }
            }
            _ => Ok(()),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Manifest {
    pub version: u32,
    /// "applying" while the install runs, then "complete"; "changing" while the dll gets another name, "removing"
    /// once Remove has begun. A crash leaves one of these, and then only Remove works on the folder.
    pub status: String,
    pub app_version: String,
    pub release: String,
    pub installed_at: String,
    pub exe: String,
    pub proxy_name: String,
    pub game_dir: String,
    /// Folders we created, in creation order (parents first). Recorded before the folder is created.
    pub created_dirs: Vec<String>,
    /// Steps finished, in order.
    pub entries: Vec<Entry>,
    /// The step that was started but not finished (write-ahead: saved before the step runs).
    #[serde(default)]
    pub pending: Option<Entry>,
    /// SHA-256 of the release's own OptiScaler.ini; a copy is in the app folder for "Reset to preset".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ini: Option<String>,
    /// Further file names entries may use: OptiScaler is being given another name, or the original under an earlier
    /// name could not be put back yet (see `settings`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_proxies: Vec<String>,
    /// SHA-256 of the release zip it was installed or updated from, if it was downloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_sha256: Option<String>,
    /// Files the release brings where the player kept their own. None: set up before this was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<Vec<String>>,
    /// A change (Update or Extras) that is not finished (see `change`). While it is here the record has version 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Journal>,
    /// The optional packs in the game. None: set up before this was recorded (see `packs::in_game`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packs: Option<Vec<InstalledPack>>,
}

/// An optional pack that is in a game.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct InstalledPack {
    pub id: String,
    /// For kernel sets also the folder name under OptiScaler/nr_kernels.
    pub name: String,
    pub kind: Kind,
    /// Of the pack's zip; "" if not known (or it has none).
    #[serde(default)]
    pub sha256: String,
}

/// What an update does to the files, written before the first one moves.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Journal {
    /// All new files are in; only the old ones beside them are left to delete.
    pub committed: bool,
    /// How many `created_dirs` there were before the update made more.
    pub dirs_before: usize,
    pub ops: Vec<Op>,
}

/// One file of an update: the old one (if any) moves aside, then the new one, or the game's own file from the backup
/// folder, takes its name.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Op {
    pub path: String,
    /// SHA-256 of the file that is there now; None if none is.
    #[serde(default)]
    pub old: Option<String>,
    /// Where the old file goes and stays (in the backup folder). None: it waits as `<path>.f5old` and is deleted.
    #[serde(default)]
    pub aside: Option<String>,
    /// SHA-256 of the new file; None if the file goes.
    #[serde(default)]
    pub new: Option<String>,
    /// The new file's name in the release.
    #[serde(default)]
    pub source: String,
    /// Backup of the game's own file, which returns in place of ours.
    #[serde(default)]
    pub restore: Option<String>,
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Manifest> {
        let name_ok = path.file_name().and_then(|n| n.to_str()).map_or(false, |n| n.eq_ignore_ascii_case(MANIFEST_NAME));
        if !name_ok {
            return Err(Error::Plan("that is not an OptiScaler-F5 install file".into()));
        }
        // every command that changes a game starts here, so a save cut off half-way is put right before anything reads
        put_back(path)?;
        put_back(&path.with_file_name("OptiScaler.ini"))?;
        let data = std::fs::read(path).map_err(|e| Error::io("read manifest", path, e))?;
        let m: Manifest = serde_json::from_slice(&data)
            .map_err(|e| Error::Data { path: path.display().to_string(), reason: e.to_string() })?;
        if m.version != 1 && !(m.version == 2 && m.update.is_some()) {
            return Err(Error::Data { path: path.display().to_string(), reason: format!("unknown version {}", m.version) });
        }
        m.check()?;
        Ok(m)
    }

    /// Nothing is trusted on load, and nothing is saved that could not be loaded again.
    pub(crate) fn check(&self) -> Result<()> {
        paths::check_file_name(&self.exe)?;
        mapping::check_proxy(&self.proxy_name)?;
        for o in &self.other_proxies {
            mapping::check_proxy(o)?;
        }
        for e in self.entries.iter().chain(self.pending.iter()) {
            let other = self.other_proxies.iter().find(|o| e.path().eq_ignore_ascii_case(o));
            e.check(other.unwrap_or(&self.proxy_name), &self.exe)?;
        }
        for op in self.update.iter().flat_map(|u| u.ops.iter()) {
            let backups = op.aside.iter().chain(op.restore.iter());
            let as_add = Entry::Add { path: op.path.clone(), sha256: String::new(), size: 0, source: String::new() };
            as_add.check(&self.proxy_name, &self.exe)?;
            for b in backups {
                Entry::Backup { path: op.path.clone(), backup_path: b.clone(), crc32: String::new(), sha256: String::new() }.check(&self.proxy_name, &self.exe)?;
            }
        }
        // a pack's name becomes a folder name
        for p in self.packs.iter().flatten() {
            paths::check_file_name(&p.name)?;
            if p.id.is_empty() || !p.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Err(Error::BadPath { path: p.id.clone(), reason: "not the id of a pack".into() });
            }
        }
        for d in &self.created_dirs {
            let d = paths::check_rel(d)?;
            if !d.to_ascii_lowercase().split('/').next().map_or(false, |f| f == "optiscaler" || f == "optiscaler-f5 backup") {
                return Err(Error::BadPath { path: d, reason: "not a folder OptiScaler-F5 creates".into() });
            }
        }
        Ok(())
    }

    /// Not finished: an install, a change or a Remove stopped half-way.
    pub fn unfinished(&self) -> bool {
        self.status != "complete" || self.pending.is_some() || self.update.is_some()
    }

    /// What to tell the player who wants to change an unfinished game.
    pub fn not_ready(&self) -> String {
        if self.update.is_some() {
            return "A change of this game stopped half-way. In Installed games, press Update or Remove for it first.".into();
        }
        "An earlier setup, change or removal of this game did not finish. Remove it first, then set the game up again.".into()
    }

    /// Write the manifest for the first time. Fails if one exists (this is also the lock against a second
    /// instance of the app installing into the same folder at the same time).
    pub fn create(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| Error::Apply(e.to_string()))?;
        put_back(path)?; // a record that only stepped aside still counts as there
        let mut f = match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::AlreadyInstalled { manifest_path: path.display().to_string() })
            }
            Err(e) => return Err(Error::io("create install record", path, e)),
        };
        f.write_all(&json).and_then(|_| f.sync_all()).map_err(|e| Error::io("write install record", path, e))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.check()?;
        let json = serde_json::to_vec_pretty(self).map_err(|e| Error::Apply(e.to_string()))?;
        write_atomic(path, &json)
    }

    /// For each file we wrote: the hash it should have now (the last Add / IniSet that touched it) and, for an
    /// ini edit that was started but not finished, the hash it has if the edit did land.
    pub fn expected_hashes(&self) -> Vec<(String, String, Option<String>)> {
        let mut order: Vec<String> = Vec::new();
        let mut map: HashMap<String, (String, Option<String>)> = HashMap::new();
        for e in &self.entries {
            match e {
                Entry::Add { path, sha256, .. } => {
                    if !map.contains_key(path) {
                        order.push(path.clone());
                    }
                    map.insert(path.clone(), (sha256.clone(), None));
                }
                Entry::IniSet { path, after_sha256, .. } => {
                    map.insert(path.clone(), (after_sha256.clone(), None));
                }
                Entry::Backup { .. } => {}
            }
        }
        // One of our files was being replaced by another of ours: either may be there.
        if let Some(Entry::Add { path, sha256, .. }) = &self.pending {
            if let Some(v) = map.get_mut(path) {
                v.1 = Some(sha256.clone());
            }
        }
        if let Some(Entry::IniSet { path, after_sha256, .. }) = &self.pending {
            if let Some(v) = map.get_mut(path) {
                v.1 = Some(after_sha256.clone());
            }
        }
        order.into_iter().map(|p| { let (h, alt) = map[&p].clone(); (p, h, alt) }).collect()
    }

    pub fn game_dir_of(manifest_path: &Path) -> Result<PathBuf> {
        manifest_path
            .parent()
            .map(|p| p.to_path_buf())
            .ok_or_else(|| Error::Plan("manifest has no folder".into()))
    }
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write via a uniquely named temp file in the same folder (flushed to disk), then rename over the target.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp-f5setup-{}-{}", std::process::id(), n));
    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        paths::retry(|| std::fs::rename(&tmp, path)).or_else(|e| replace_held(&tmp, path, &held_path(path), e))
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::io("write", path, e));
    }
    Ok(())
}

/// Where `path` waits while its new version takes its name (`replace_held`): one name per file, so it can be found.
pub(crate) fn held_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".f5held");
    path.with_file_name(name)
}

/// A save that was cut off between moving the old file aside and putting the new one in: the old one gets its name
/// back. If both are there, the file under its own name wins and the other is left over.
pub(crate) fn put_back(path: &Path) -> Result<()> {
    let held = held_path(path);
    if !std::fs::symlink_metadata(&held).is_ok_and(|m| m.is_file() && !paths::is_reparse(&m)) {
        return Ok(());
    }
    match std::fs::symlink_metadata(path) {
        Ok(_) => {
            let _ = std::fs::remove_file(&held);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => paths::retry(|| std::fs::rename(&held, path)).map_err(|_| {
            Error::Plan(format!(
                "{} is missing: saving it was cut off, and the earlier copy could not be moved back. Close the game, its launcher and any overlay, then rename {} to {}.",
                path.display(),
                held.display(),
                path.file_name().unwrap_or_default().to_string_lossy()
            ))
        }),
        Err(_) => Ok(()),
    }
}

/// Windows can refuse to overwrite a file while something in the system still holds it, for far longer than a retry
/// waits (seen with OptiScaler.ini: a handle of the System process, as a virus scanner's driver would have). Such a
/// file can still be renamed, so the old one steps aside first and comes back if the new one cannot take its place.
/// A read-only file, or a folder, is refused as before.
fn replace_held(tmp: &Path, path: &Path, old: &Path, why: std::io::Error) -> std::io::Result<()> {
    let plain = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !paths::is_reparse(&m) && !m.permissions().readonly());
    if why.kind() != std::io::ErrorKind::PermissionDenied || !plain || std::fs::rename(path, old).is_err() {
        return Err(why);
    }
    if let Err(e) = paths::retry(|| std::fs::rename(tmp, path)) {
        let _ = paths::retry(|| std::fs::rename(old, path));
        return Err(e);
    }
    let _ = paths::retry(|| std::fs::remove_file(old));
    Ok(())
}

#[cfg(all(test, windows))]
mod held_tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt;

    /// A file loaded as an image cannot be overwritten, only renamed: the same refusal as the one in the field.
    #[test]
    fn a_file_that_cannot_be_overwritten_is_still_replaced() {
        #[link(name = "kernel32")]
        extern "system" {
            fn LoadLibraryExW(name: *const u16, file: *const u8, flags: u32) -> *mut u8;
            fn FreeLibrary(module: *mut u8) -> i32;
        }
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("OptiScaler.ini");
        let windows = std::env::var_os("SystemRoot").unwrap();
        std::fs::copy(Path::new(&windows).join("System32").join("version.dll"), &target).unwrap();
        let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: a valid, terminated path; the module is freed below and never called into.
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null(), 0x20) }; // as an image, not run
        assert!(!module.is_null());
        let other = dir.path().join("other");
        std::fs::write(&other, b"x").unwrap();
        assert!(std::fs::rename(&other, &target).is_err(), "the fixture no longer refuses a plain overwrite");
        write_atomic(&target, b"new").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        // SAFETY: the handle from above, freed once.
        unsafe { FreeLibrary(module) };
    }
}
