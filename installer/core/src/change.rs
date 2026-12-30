//! Change many files of an installed game: Update (to another release) and Extras (add, take out or replace optional
//! packs). What comes and what goes is compared with the install record and with what is on disk, shown as a change
//! list (`preview`, `extras_preview`), and then applied (`apply`, `extras_apply`).
//!
//! What is never touched: the player's OptiScaler.ini (an update only puts one in when there is none), the Neural
//! Rendering file, and anything neither a release nor a pack brings and the setup did not put there. An update leaves
//! the files of optional packs (apart from a kernel set's `nr_engine.dll`, which is always the release's); Extras leaves
//! the release's files, apart from a kernel set that goes with its pack.
//!
//! Safety: every new file is first written and checked as `<name>.f5new` beside its target, and only then swapped in;
//! the old one waits as `<name>.f5old` (or in the backup folder, if it stays). The record holds a journal of all of
//! that before anything moves, so a failure puts the old version back, and after a crash `recover` does the same (or,
//! if everything was already in, only tidies up). While the journal is there the record has version 2, which a setup
//! from before updates refuses to read, so it cannot act on a half-done folder.
use crate::apply::{copy_hashed, ensure_parents, write_readme};
use crate::error::{Error, Result};
use crate::hashing::{hash_file, sha256_bytes, sha256_file};
use crate::log::{AppDirs, Logger};
use crate::manifest::{Entry, InstalledPack, Journal, Manifest, Op, BACKUP_DIR};
use crate::mapping::{map_entry, map_pack, Mapped, NVFP4_SOURCE, PACK_SOURCE, RUNTIME_SOURCE};
use crate::package::{StagedFile, StagedPackage};
use crate::packs::{self, Kind, PackOffer};
use crate::plan::{engine_set, free_stamp, hand_added_set, Choice, Existing, Skipped};
use crate::progress::Progress;
use crate::remove::kept_name;
use crate::settings::{faults, store_default_ini};
use crate::{ini, nvfp4, paths, registry, sets, space};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const INI: &str = "OptiScaler.ini";
/// The DLSS frame generation files; not every release is built with them.
const STREAMLINE: &str = "optiscaler/streamline/";
/// The only places a pack writes, and takes files out of.
const KERNELS: &str = "optiscaler/nr_kernels/";
const WEIGHTS: &str = "optiscaler/nr_weights/";
const NVFP4: &str = "optiscaler/nvfp4/";

const README: &str = "OptiScaler-F5 Setup moved these files here while it changed OptiScaler-F5.\r\n\r\nFiles the game had itself come back with OptiScaler-F5 Setup > Installed games > Remove. A file you had changed stays here; copy it back by hand if you want it.\r\n";

/// The release an update goes to.
#[derive(Clone, Debug)]
pub struct Target<'a> {
    /// The release zip's name, as the record will show it.
    pub release: &'a str,
    /// Of the release zip, if known.
    pub sha256: Option<&'a str>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub path: String,
    pub why: String,
}

/// The change list.
#[derive(Serialize, Clone, Debug)]
pub struct Preview {
    pub from: String,
    pub to: String,
    /// Some(true): the new release is older than the one in the game. None: the two cannot be compared.
    pub older: Option<bool>,
    /// Our files that get new content.
    pub update: Vec<String>,
    /// Files that are not there now (some were: see `missing`).
    pub add: Vec<String>,
    /// Ours, not in the new release any more.
    pub delete: Vec<String>,
    /// The game's own files that come back because ours goes.
    pub restore: Vec<String>,
    /// Files moved to the backup folder first.
    pub backup: Vec<Line>,
    /// Of `add`: files the setup had put there that were gone.
    pub missing: Vec<String>,
    /// Files that stay as they are although the new release differs or no longer has them.
    pub stays: Vec<Line>,
    /// Files that are not ours and are where the new release brings one: the player chooses.
    pub existing: Vec<Existing>,
    pub left_out: Vec<Skipped>,
    pub warnings: Vec<String>,
    /// Said under the list.
    pub notes: Vec<String>,
    /// Nothing at all would change.
    pub up_to_date: bool,
    pub game_running: bool,
    /// Identifies exactly what was shown; `apply` refuses if anything changed since.
    pub token: String,
}

struct Work {
    m: Manifest,
    game_dir: PathBuf,
    ops: Vec<Op>,
    /// The record as it will be once everything is in.
    next: Manifest,
    preview: Preview,
    /// Bytes of new files.
    bytes: u64,
}

/// `v0.1.43` and `nightly-20261230` of a release name, to say which of two is newer. A nightly of a version is built
/// after that version's release.
fn age(name: &str) -> Option<([u32; 4], u32)> {
    let lower = name.to_ascii_lowercase();
    let at = lower.match_indices('v').map(|(i, _)| i + 1).find(|&i| lower[i..].starts_with(|c: char| c.is_ascii_digit()))?;
    let digits: String = lower[at..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let mut v = [0u32; 4];
    let parts: Vec<&str> = digits.trim_end_matches('.').split('.').collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    for (slot, p) in v.iter_mut().zip(parts) {
        *slot = p.parse().ok()?;
    }
    let night = match lower.split_once("nightly-") {
        Some((_, d)) => d.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()?,
        None => 0,
    };
    Some((v, night))
}

/// Some(true) if `to` is older than `from`; None if either name says too little.
pub fn older(from: &str, to: &str) -> Option<bool> {
    Some(age(to)? < age(from)?)
}

/// Is this the release the game already has, as far as name and hash tell?
pub fn same_release(manifest_path: &Path, name: &str, sha256: &str) -> Result<bool> {
    let m = Manifest::load(manifest_path)?;
    Ok(m.release.eq_ignore_ascii_case(name) && m.release_sha256.as_deref().is_none_or(|s| s.eq_ignore_ascii_case(sha256)))
}

fn from_release(source: &str) -> bool {
    !(source.starts_with(PACK_SOURCE) || source.starts_with(NVFP4_SOURCE) || source == RUNTIME_SOURCE)
}

/// Some(hash) of a plain file, None if nothing is there.
fn on_disk(game_dir: &Path, rel: &str) -> Result<Option<(String, String)>> {
    let p = paths::join(game_dir, rel);
    match fs::symlink_metadata(&p) {
        Ok(m) if m.is_file() && !paths::is_reparse(&m) => hash_file(&p).map(|h| Some((h.0, h.1))).map_err(|e| locked(e, rel)),
        Ok(_) => Err(Error::Plan(format!("{} exists and is a folder or link, not a file; it is left alone, so the game cannot be changed", rel))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io("look at", &p, e)),
    }
}

/// A file of the game that something holds: said in words the player can act on.
fn locked(e: Error, rel: &str) -> Error {
    let held = match &e {
        Error::AccessDenied { .. } => true,
        Error::Io { source, .. } => matches!(source.raw_os_error(), Some(32) | Some(33)),
        _ => false,
    };
    if held {
        Error::Plan(format!("{} is in use. Close the game, its launcher and any overlay, then try again.", rel))
    } else {
        e
    }
}

/// The record's Add entry of each path (lower case).
fn adds(m: &Manifest) -> HashMap<String, (String, String)> {
    m.entries
        .iter()
        .filter_map(|e| match e {
            Entry::Add { path, source, .. } => Some((path.to_ascii_lowercase(), (path.clone(), source.clone()))),
            _ => None,
        })
        .collect()
}

/// A change list being put together; Update and Extras fill it, each with what comes and what goes.
struct Walk {
    m: Manifest,
    game_dir: PathBuf,
    /// The record's Add entry of each path, and the hash the file should have.
    recorded: HashMap<String, (String, String)>,
    hashes: HashMap<String, String>,
    next: Manifest,
    ops: Vec<Op>,
    pre: Preview,
    /// Files the player keeps where we bring one.
    kept: Vec<String>,
    /// The backup folder of this change, once a file needs one.
    stamp: Option<String>,
    /// Extras, not Update.
    extras: bool,
    bytes: u64,
}

impl Walk {
    fn new(manifest_path: &Path, to: Option<&str>) -> Result<Walk> {
        let m = Manifest::load(manifest_path)?;
        let game_dir = Manifest::game_dir_of(manifest_path)?;
        if m.unfinished() {
            return Err(Error::Plan(m.not_ready()));
        }
        let pre = Preview {
            from: m.release.clone(),
            to: to.unwrap_or(&m.release).to_string(),
            older: to.and_then(|to| older(&m.release, to)),
            update: Vec::new(),
            add: Vec::new(),
            delete: Vec::new(),
            restore: Vec::new(),
            backup: Vec::new(),
            missing: Vec::new(),
            stays: Vec::new(),
            existing: Vec::new(),
            left_out: Vec::new(),
            warnings: Vec::new(),
            notes: Vec::new(),
            up_to_date: false,
            game_running: paths::exe_is_running(&game_dir.join(&m.exe)),
            token: String::new(),
        };
        let recorded = adds(&m);
        let hashes = m.expected_hashes().into_iter().map(|(p, h, _)| (p.to_ascii_lowercase(), h)).collect();
        Ok(Walk { next: m.clone(), m, game_dir, recorded, hashes, ops: Vec::new(), pre, kept: Vec::new(), stamp: None, extras: to.is_none(), bytes: 0 })
    }

    fn in_backup(&mut self, rel: &str) -> Result<String> {
        if self.stamp.is_none() {
            self.stamp = Some(free_stamp(&self.game_dir)?);
        }
        Ok(format!("{}/{}/{}", BACKUP_DIR, self.stamp.as_deref().unwrap_or_default(), rel))
    }

    fn drop_add(&mut self, path: &str) {
        self.next.entries.retain(|e| !matches!(e, Entry::Add { path: p, .. } | Entry::IniSet { path: p, .. } if p.eq_ignore_ascii_case(path)));
    }

    /// A step that puts `f` at its path.
    fn put(&mut self, mut op: Op, f: &StagedFile) {
        op.new = Some(f.sha256.clone());
        op.source = f.zip_path.clone();
        self.bytes += f.size;
        self.ops.push(op);
    }

    /// What comes, sorted by path, each path once.
    fn come(&mut self, new: &[(String, &StagedFile)], choices: &HashMap<String, Choice>) -> Result<()> {
        let proxy = self.m.proxy_name.clone();
        let dests: Vec<(String, String, String, u64)> = new.iter().map(|(d, f)| (d.clone(), f.zip_path.clone(), f.sha256.clone(), f.size)).collect();
        for (path, f) in new {
            let key = path.to_ascii_lowercase();
            let add = Entry::Add { path: path.clone(), sha256: f.sha256.clone(), size: f.size, source: f.zip_path.clone() };
            let ours = self.recorded.get(&key).cloned();
            // The player's settings file: only when there is none.
            if path.eq_ignore_ascii_case(INI) {
                if fs::symlink_metadata(self.game_dir.join(INI)).is_ok() {
                    continue;
                }
                self.drop_add(path);
                self.next.entries.push(add);
                self.put(Op { path: path.clone(), ..Op::default() }, f);
                self.pre.add.push(path.clone());
                continue;
            }
            // In an update a pack's file stays the pack's, apart from a set's engine dll.
            if let Some((_, source)) = &ours {
                if !self.extras && !from_release(source) && engine_set(path).is_none() {
                    continue;
                }
            }
            let disk = on_disk(&self.game_dir, path)?;
            // The game's own file, put back by hand: its old backup entry is void and it counts as not ours.
            let put_back = disk.as_ref().is_some_and(|(sha, _)| {
                self.m.entries.iter().any(|e| matches!(e, Entry::Backup { path: p, sha256, backup_path, .. }
                    if p.eq_ignore_ascii_case(path) && sha256 == sha && fs::symlink_metadata(paths::join(&self.game_dir, backup_path)).is_err()))
            });
            if put_back {
                self.next.entries.retain(|e| !matches!(e, Entry::Backup { path: p, .. } if p.eq_ignore_ascii_case(path)));
                self.drop_add(path);
            }
            let want = self.hashes.get(&key).filter(|_| ours.is_some() && !put_back).cloned();
            match (want, disk) {
                (Some(want), Some((now, _))) => {
                    if now == f.sha256 {
                        // with Extras the record also says which of the two it is now, a pack's file or not
                        if want != now || (self.extras && ours.as_ref().is_some_and(|(_, s)| *s != f.zip_path)) {
                            self.drop_add(path);
                            self.next.entries.push(add);
                        }
                        continue;
                    }
                    let mut op = Op { path: path.clone(), old: Some(now.clone()), ..Op::default() };
                    self.pre.update.push(path.clone());
                    if now != want {
                        op.aside = Some(self.in_backup(path)?);
                        self.pre.backup.push(Line { path: path.clone(), why: "you changed it; it stays in the backup folder".into() });
                    }
                    self.put(op, f);
                    self.drop_add(path);
                    self.next.entries.push(add);
                }
                (Some(_), None) => {
                    self.put(Op { path: path.clone(), ..Op::default() }, f);
                    self.pre.add.push(path.clone());
                    self.pre.missing.push(path.clone());
                    self.drop_add(path);
                    self.next.entries.push(add);
                }
                (None, None) => {
                    self.put(Op { path: path.clone(), ..Op::default() }, f);
                    self.pre.add.push(path.clone());
                    self.next.entries.push(add);
                }
                (None, Some((now, crc32))) => {
                    // Without a list of what was kept at install, keeping is the safe default for an update. An extra
                    // was asked for, also over a file kept before.
                    let was_kept = self.m.kept.as_ref().is_none_or(|k| k.iter().any(|k| k.eq_ignore_ascii_case(path)));
                    let choice = choices.get(path).copied().unwrap_or_else(|| {
                        if put_back || self.extras || !(was_kept || hand_added_set(&self.game_dir, path, &dests)) {
                            Choice::default_for(path)
                        } else {
                            Choice::Keep
                        }
                    });
                    self.pre.existing.push(Existing { path: path.clone(), choice, sha256: now.clone(), is_proxy: path.eq_ignore_ascii_case(&proxy) });
                    if choice == Choice::Keep {
                        self.kept.push(path.clone());
                        if now != f.sha256 {
                            self.pre.stays.push(Line { path: path.clone(), why: "your own file is kept".into() });
                        }
                        continue;
                    }
                    let mut op = Op { path: path.clone(), old: Some(now.clone()), ..Op::default() };
                    let to = self.in_backup(path)?;
                    // A second backup entry for one path could not be put back by Remove: such a file stays in the backup.
                    let first = !self.next.entries.iter().any(|e| matches!(e, Entry::Backup { path: p, .. } if p.eq_ignore_ascii_case(path)));
                    if first {
                        self.next.entries.push(Entry::Backup { path: path.clone(), backup_path: to.clone(), crc32, sha256: now });
                    }
                    self.pre.backup.push(Line { path: path.clone(), why: if first { "there already; Remove puts it back".into() } else { "there already; it stays in the backup folder".into() } });
                    op.aside = Some(to);
                    self.put(op, f);
                    self.pre.add.push(path.clone());
                    self.next.entries.push(add);
                }
            }
        }
        Ok(())
    }

    /// Take out a file the record has as ours. One the player changed stays in an update; with Extras it goes to the
    /// backup folder. The game's own file from before comes back.
    fn take_out(&mut self, path: &str) -> Result<()> {
        let key = path.to_ascii_lowercase();
        let disk = on_disk(&self.game_dir, path)?;
        let changed = disk.as_ref().is_some_and(|d| Some(&d.0) != self.hashes.get(&key));
        if changed && !self.extras {
            self.pre.stays.push(Line { path: path.to_string(), why: "not in the new release, but you changed it".into() });
            return Ok(());
        }
        let original = self.m.entries.iter().rev().find_map(|e| match e {
            Entry::Backup { path: p, backup_path, .. } if p.eq_ignore_ascii_case(path) => Some(backup_path.clone()),
            _ => None,
        });
        let had_original = original.is_some();
        let original = match original {
            Some(b) if fs::symlink_metadata(paths::join(&self.game_dir, &b)).is_ok_and(|m| m.is_file()) && paths::reparse_ancestor(&self.game_dir, &b).is_none() => Some(b),
            _ => None,
        };
        self.drop_add(path);
        if let Some(b) = &original {
            self.next.entries.retain(|e| !matches!(e, Entry::Backup { backup_path, .. } if backup_path == b));
            self.pre.restore.push(path.to_string());
        }
        let mut aside = None;
        if disk.is_some() {
            if changed {
                aside = Some(self.in_backup(path)?);
                self.pre.backup.push(Line { path: path.to_string(), why: "you changed it; it stays in the backup folder".into() });
            }
            self.pre.delete.push(path.to_string());
            if had_original && original.is_none() {
                self.pre.warnings.push(format!("{} is taken out. The game's own file from before is no longer in the backup folder, so it cannot be put back.", path));
            }
        }
        if disk.is_some() || original.is_some() {
            self.ops.push(Op { path: path.to_string(), old: disk.map(|d| d.0), aside, restore: original, ..Op::default() });
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Work> {
        // Choices for files that are no longer in question stay remembered.
        let asked: HashSet<String> = self.pre.existing.iter().map(|e| e.path.to_ascii_lowercase()).collect();
        for k in self.m.kept.iter().flatten() {
            // with Extras, a file of ours that went in there is no longer the player's kept one
            let replaced = self.extras && self.ops.iter().any(|o| o.new.is_some() && o.path.eq_ignore_ascii_case(k));
            if !replaced && !asked.contains(&k.to_ascii_lowercase()) {
                self.kept.push(k.clone());
            }
        }
        // with Extras an older record has no such list, and keeps none
        self.next.kept = (!self.extras || self.m.kept.is_some()).then(|| std::mem::take(&mut self.kept));
        let Walk { m, game_dir, next, ops, mut pre, bytes, .. } = self;
        if pre.existing.iter().any(|e| e.is_proxy && e.choice == Choice::Keep) {
            pre.warnings.push(format!("{} is your own file and stays, so the game does not load OptiScaler-F5.", m.proxy_name));
        }
        // The same files under another name or from another zip still move the record.
        let same_release = next.release.eq_ignore_ascii_case(&m.release) && m.release_sha256.as_ref().zip(next.release_sha256.as_ref()).is_none_or(|(a, b)| a.eq_ignore_ascii_case(b));
        pre.up_to_date = ops.is_empty() && next.entries == m.entries && next.default_ini == m.default_ini && next.packs == m.packs && same_release;
        next.check()?;
        // What was shown, without the backup folder's name: that holds the time, which moves on between the two calls.
        let shown = serde_json::to_string(&(&game_dir, &pre.update, &pre.add, &pre.delete, &pre.restore, &pre.backup, &pre.existing, &next.release, &next.default_ini, &next.packs))
            .and_then(|a| Ok(a + &serde_json::to_string(&ops.iter().map(|o| (&o.path, &o.old, &o.new, o.aside.is_some(), o.restore.is_some())).collect::<Vec<_>>())?))
            .map_err(|e| Error::Apply(e.to_string()))?;
        pre.token = sha256_bytes(shown.as_bytes());
        Ok(Work { m, game_dir, ops, next, preview: pre, bytes })
    }
}

fn skipped(path: String, link: &str) -> Skipped {
    Skipped { path, reason: format!("\"{}\" in the game folder is a junction or link; files are not written through it", link) }
}

/// Sorted by path; two files for one path are refused.
fn sorted(new: &mut [(String, &StagedFile)]) -> Result<()> {
    new.sort_by_key(|n| n.0.to_ascii_lowercase());
    match new.windows(2).find(|w| w[0].0.eq_ignore_ascii_case(&w[1].0)) {
        Some(w) => Err(Error::Plan(format!("the release would put two files at {}", w[0].0))),
        None => Ok(()),
    }
}

fn work(manifest_path: &Path, staged: &StagedPackage, to: &Target, choices: &HashMap<String, Choice>) -> Result<Work> {
    let mut w = Walk::new(manifest_path, Some(to.release))?;
    let proxy = w.m.proxy_name.clone();

    // What the new release brings, by path in the game.
    let mut new: Vec<(String, &StagedFile)> = Vec::new();
    for f in &staged.files {
        let Mapped::Install(dest) = map_entry(&f.zip_path, &proxy) else { continue };
        if dest.eq_ignore_ascii_case(crate::runtime::FILE) {
            continue;
        }
        match paths::reparse_ancestor(&w.game_dir, &dest) {
            Some(link) => w.pre.left_out.push(skipped(dest, &link)),
            None => new.push((dest, f)),
        }
    }
    if !new.iter().any(|n| n.0 == proxy) {
        return Err(Error::Plan("the release zip has no OptiScaler.dll".into()));
    }
    sorted(&mut new)?;

    // A kernel set the player or a pack added to: its engine dll still follows the release.
    let engines: Vec<(&str, &StagedFile)> = new.iter().filter_map(|n| Some((engine_set(&n.0)?, n.1))).collect();
    let all_alike = engines.windows(2).all(|w| w[0].1.sha256 == w[1].1.sha256);
    let brought: HashSet<String> = new.iter().map(|n| n.0.to_ascii_lowercase()).collect();
    let mut extra_engines: Vec<(String, &StagedFile)> = Vec::new();
    for (key, (path, _)) in &w.recorded {
        let Some(set) = engine_set(path) else { continue };
        if brought.contains(key) || paths::reparse_ancestor(&w.game_dir, path).is_some() {
            continue;
        }
        // only a set that stays: one a pack brought (nvfp4 files go to OptiScaler/nvfp4, not into a set)
        let folder = format!("{}{}/", KERNELS, set.to_ascii_lowercase());
        let stays = w.recorded.iter().any(|(k, (_, source))| k.starts_with(&folder) && !from_release(source));
        let engine = engines.iter().find(|e| e.0.eq_ignore_ascii_case(set)).or_else(|| engines.first().filter(|_| all_alike));
        if let (true, Some((_, f))) = (stays, engine) {
            extra_engines.push((path.clone(), f));
        }
    }
    new.extend(extra_engines);
    new.sort_by_key(|n| n.0.to_ascii_lowercase());
    w.come(&new, choices)?;

    // Ours from an earlier release that the new one does not have.
    let in_release: HashSet<String> = new.iter().map(|n| n.0.to_ascii_lowercase()).chain(w.pre.left_out.iter().map(|s| s.path.to_ascii_lowercase())).collect();
    let mut gone: Vec<(String, String)> = w.recorded.iter().filter(|(k, (_, s))| !in_release.contains(*k) && from_release(s)).map(|r| r.1.clone()).collect();
    gone.sort_by_key(|g| g.0.to_ascii_lowercase());
    // A release built without them says nothing about them: the ones in the game stay, still ours to remove.
    let no_streamline = !in_release.iter().any(|p| p.starts_with(STREAMLINE));
    for (path, _) in gone {
        let key = path.to_ascii_lowercase();
        if path.eq_ignore_ascii_case(INI) || path.eq_ignore_ascii_case(crate::runtime::FILE) || paths::reparse_ancestor(&w.game_dir, &path).is_some() {
            continue;
        }
        // part of a set that a pack also brought: the set stays whole
        if let Some(set) = engine_set(&path) {
            let folder = format!("{}{}/", KERNELS, set.to_ascii_lowercase());
            if w.recorded.iter().any(|(k, (_, s))| k.starts_with(&folder) && !from_release(s)) {
                continue;
            }
        }
        if no_streamline && key.starts_with(STREAMLINE) {
            if on_disk(&w.game_dir, &path)?.is_some() {
                w.pre.stays.push(Line { path: path.clone(), why: "this release does not bring it".into() });
            }
            continue;
        }
        w.take_out(&path)?;
    }

    w.next.release = to.release.to_string();
    w.next.release_sha256 = to.sha256.map(str::to_string);
    if let Some(ini) = staged.files.iter().find(|f| f.zip_path.eq_ignore_ascii_case(INI)) {
        w.next.default_ini = Some(ini.sha256.clone());
    }
    if let Some(link) = w.pre.left_out.first() {
        w.pre.warnings.push(format!("{} files of the new release are left out: {}.", w.pre.left_out.len(), link.reason));
    }
    w.finish()
}

/// What Extras is asked to do. `offered` are the packs of the release page the player looked at (none without the
/// network); `add` the ids of packs to put in, also a newer one of a pack that is in; `remove` those to take out.
#[derive(Clone, Debug, Default)]
pub struct Extras {
    pub offered: Vec<PackOffer>,
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

/// The engine dll for a set that is new in the game: a copy of the one the release put into another set. No pack brings
/// it: a pack's may be older.
fn engine_copy(w: &Walk, staged: &StagedPackage, dest: &str) -> Result<StagedFile> {
    let none = || Error::Plan("Press Update for this game first, then add extras.".into());
    let mut donors: Vec<(&String, &String)> = Vec::new();
    for (key, (path, source)) in &w.recorded {
        if engine_set(path).is_none() || !from_release(source) || paths::reparse_ancestor(&w.game_dir, path).is_some() {
            continue;
        }
        let Some(want) = w.hashes.get(key) else { continue };
        if on_disk(&w.game_dir, path)?.is_some_and(|d| d.0 == *want) {
            donors.push((path, want));
        }
    }
    let (from, sha256) = *donors.first().ok_or_else(none)?;
    if donors.iter().any(|d| d.1 != sha256) {
        return Err(none());
    }
    let at = staged.path_of(dest);
    if let Some(dir) = at.parent() {
        fs::create_dir_all(dir).map_err(|e| Error::io("create staging folder", dir, e))?;
    }
    let _ = fs::remove_file(&at); // from an earlier look at the list
    let from = paths::join(&w.game_dir, from);
    copy_hashed(&from, &at, sha256, dest, None)?;
    let size = fs::metadata(&at).map_err(|e| Error::io("look at", &at, e))?.len();
    Ok(StagedFile { zip_path: dest.to_string(), sha256: sha256.clone(), size })
}

/// The files of wilsjo2's that are still needed once this change is done, as lower-case paths below the nvfp4 folder.
/// Err says why that cannot be told; then all stay.
fn nvfp4_needed(w: &Walk, ask: &Extras, staying: &[InstalledPack], new: &[(String, &StagedFile)], going: &HashSet<String>) -> Result<std::result::Result<HashSet<String>, String>> {
    let mut needed: HashSet<String> = new.iter().filter_map(|n| n.0.to_ascii_lowercase().strip_prefix(NVFP4).map(str::to_string)).collect();
    // An older record without the list of extras: what is in can only be told with the list of a release.
    if w.m.packs.is_none() && ask.offered.is_empty() {
        return Ok(Err("without the list of extras the setup cannot tell what else needs them".into()));
    }
    // The set.txt of a set in the game: its nvfp4 files, or false if it cannot be read.
    let from_set = |set: &str, needed: &mut HashSet<String>| match sets::read(&w.game_dir, set) {
        Some(list) => {
            if list.from_nvfp4() {
                needed.extend(list.files.iter().map(|f| f.0.to_ascii_lowercase()));
            }
            true
        }
        None => false,
    };
    // A set of the player's own needs what its list names.
    let folders: Vec<String> = fs::read_dir(w.game_dir.join("OptiScaler/nr_kernels"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    for set in &folders {
        let rel = format!("OptiScaler/nr_kernels/{}/set.txt", set);
        let key = rel.to_ascii_lowercase();
        if going.contains(&key) || fs::symlink_metadata(paths::join(&w.game_dir, &rel)).is_err() {
            continue;
        }
        let ours = w.recorded.contains_key(&key) && on_disk(&w.game_dir, &rel)?.is_some_and(|d| Some(&d.0) == w.hashes.get(&key));
        if !ours && !from_set(set, &mut needed) {
            return Ok(Err(format!("the setup did not put the set \"{}\" there, so it cannot tell what it needs", set)));
        }
    }
    let named = |files: &[nvfp4::Need]| files.iter().map(|f| f.0.to_ascii_lowercase()).collect::<Vec<_>>();
    for p in staying.iter().filter(|p| p.kind != Kind::Weights) {
        let offered = ask.offered.iter().find(|o| o.id == p.id);
        if ask.add.contains(&p.id) {
            needed.extend(offered.map(|o| named(&o.nvfp4)).unwrap_or_default());
        } else if !from_set(&p.name, &mut needed) {
            match offered {
                Some(o) => needed.extend(named(&o.nvfp4)),
                None => return Ok(Err(format!("the list of \"{}\" cannot be read", p.name))),
            }
        }
    }
    // the set the game is set to use, unless it goes itself
    let in_use = fs::read(w.game_dir.join(INI)).ok().and_then(|d| ini::get_value(&d, "DlssNr", "KernelSet"));
    if let Some(set) = folders.iter().find(|f| in_use.as_ref().is_some_and(|u| u.eq_ignore_ascii_case(f))) {
        let rel = format!("OptiScaler/nr_kernels/{}/set.txt", set);
        if !going.contains(&rel.to_ascii_lowercase()) && fs::symlink_metadata(paths::join(&w.game_dir, &rel)).is_ok() && !from_set(set, &mut needed) {
            return Ok(Err(format!("the list of \"{}\", which the game uses, cannot be read", set)));
        }
    }
    Ok(Ok(needed))
}

/// What the game is told to use that is about to be taken out.
fn in_use_warnings(w: &Walk, taken: &[InstalledPack], going: &HashSet<String>) -> Vec<String> {
    let data = fs::read(w.game_dir.join(INI)).unwrap_or_default();
    let mut out = Vec::new();
    let value = |key: &str| ini::get_value(&data, "DlssNr", key).unwrap_or_default();
    let set = value("KernelSet");
    if let Some(p) = taken.iter().find(|p| p.kind != Kind::Weights && p.name.eq_ignore_ascii_case(&set)) {
        out.push(format!("The game is set to use the kernel set \"{}\", which is taken out. Choose another one in Configure.", p.name));
    }
    for key in ["WeightsSetA", "WeightsSetB"] {
        let folder = value(key);
        let prefix = format!("{}{}/", WEIGHTS, folder.to_ascii_lowercase());
        let message = format!("The game is set to use the model weights \"{}\", which are taken out. Choose others in Configure.", folder);
        if !folder.is_empty() && going.iter().any(|g| g.starts_with(&prefix)) && !out.contains(&message) {
            out.push(message);
        }
    }
    out
}

fn extras_work(manifest_path: &Path, staged: &StagedPackage, ask: &Extras, choices: &HashMap<String, Choice>) -> Result<Work> {
    let mut w = Walk::new(manifest_path, None)?;
    let in_game = packs::in_game(&w.m, &w.game_dir, &ask.offered);
    let stale = || Error::Plan("The extras of this game changed. Go back and look at them again.".into());
    for id in &ask.add {
        if ask.remove.contains(id) || !ask.offered.iter().any(|p| &p.id == id) || !staged.packs.iter().any(|p| &p.id == id) {
            return Err(stale());
        }
    }
    if staged.packs.iter().any(|p| !ask.add.contains(&p.id)) || ask.remove.iter().any(|id| !in_game.iter().any(|p| &p.id == id)) {
        return Err(stale());
    }

    // What comes: the files of the added packs, and wilsjo2's that they need and the game lacks.
    let mut new: Vec<(String, &StagedFile)> = Vec::new();
    let mut engines: Vec<String> = Vec::new(); // sets that need an engine dll
    for f in &staged.files {
        let dest = match f.zip_path.strip_prefix(PACK_SOURCE).and_then(|r| r.split_once('/')) {
            Some((id, path)) => {
                let p = staged.packs.iter().find(|p| p.id == id).ok_or_else(|| Error::Plan(format!("unknown pack in {}", f.zip_path)))?;
                let dest = map_pack((p.kind == Kind::Kernels).then_some(p.name.as_str()), path)
                    .ok_or_else(|| Error::Plan(format!("the pack {} may not bring {}", p.name, path)))?;
                if engine_set(&dest).is_some() {
                    engines.push(dest);
                    continue;
                }
                dest
            }
            None => f
                .zip_path
                .strip_prefix(NVFP4_SOURCE)
                .filter(|d| d.to_ascii_lowercase().starts_with(NVFP4))
                .ok_or_else(|| Error::Plan(format!("{} is not part of an extra", f.zip_path)))?
                .to_string(),
        };
        match paths::reparse_ancestor(&w.game_dir, &dest) {
            Some(link) => w.pre.left_out.push(skipped(dest, &link)),
            None => new.push((dest, f)),
        }
    }
    let mut copies: Vec<StagedFile> = Vec::new();
    for dest in &engines {
        if paths::reparse_ancestor(&w.game_dir, dest).is_some() {
            continue;
        }
        // one the release put there stays as it is
        let ours = w.recorded.get(&dest.to_ascii_lowercase()).is_some_and(|(_, source)| from_release(source));
        if !ours || on_disk(&w.game_dir, dest)?.is_none() {
            copies.push(engine_copy(&w, staged, dest)?);
        }
    }
    new.extend(copies.iter().map(|f| (f.zip_path.clone(), f)));
    sorted(&mut new)?;

    // What goes: the packs that are taken out, and what a newer pack no longer has.
    let coming: HashSet<String> = new.iter().map(|n| n.0.to_ascii_lowercase()).collect();
    let mut held: HashSet<String> = HashSet::new(); // packs that are to go but stay
    // A release's own set has no files of its own to take: while the game uses it, it stays in.
    let in_use = fs::read(w.game_dir.join(INI)).ok().and_then(|d| ini::get_value(&d, "DlssNr", "KernelSet")).unwrap_or_default();
    for p in in_game.iter().filter(|p| p.kind == Kind::Builtin && ask.remove.contains(&p.id) && p.name.eq_ignore_ascii_case(&in_use)) {
        held.insert(p.id.clone());
        w.pre.warnings.push(format!("\"{}\" stays: the game is set to use it. Choose another kernel set in Configure first.", p.name));
    }
    let taken: Vec<InstalledPack> = in_game.iter().filter(|p| ask.remove.contains(&p.id) && !held.contains(&p.id)).cloned().collect();
    let replaced: Vec<&InstalledPack> = in_game.iter().filter(|p| ask.add.contains(&p.id)).collect();
    let folder_of = |name: &str| format!("{}{}/", KERNELS, name.to_ascii_lowercase());
    // an added set keeps its engine dll, also when another pack of the same folder goes
    let kept_engines: HashSet<String> = engines.iter().map(|e| e.to_ascii_lowercase()).collect();
    let mut gone: Vec<(String, String)> = Vec::new(); // path, pack id
    for (key, (path, source)) in &w.recorded {
        if coming.contains(key) || kept_engines.contains(key) || !(key.starts_with(KERNELS) || key.starts_with(WEIGHTS)) {
            continue;
        }
        let of = source.strip_prefix(PACK_SOURCE).and_then(|r| r.split_once('/')).map(|r| r.0);
        // a kernels pack goes with its whole set folder, the release's files there too: half a set would be broken
        let owner = taken
            .iter()
            .find(|p| of == Some(p.id.as_str()) || (p.kind == Kind::Kernels && key.starts_with(&folder_of(&p.name))))
            .or_else(|| replaced.iter().find(|p| of == Some(p.id.as_str())).copied());
        if let Some(p) = owner {
            gone.push((path.clone(), p.id.clone()));
        }
    }
    gone.sort_by_key(|g| g.0.to_ascii_lowercase());
    gone.retain(|(path, id)| {
        let link = paths::reparse_ancestor(&w.game_dir, path);
        if let Some(link) = &link {
            w.pre.stays.push(Line { path: path.clone(), why: format!("\"{}\" is a link; nothing is deleted through it", link) });
            held.insert(id.clone());
        }
        link.is_none()
    });
    let mut going: HashSet<String> = gone.iter().map(|g| g.0.to_ascii_lowercase()).collect();

    // The packs as they will be.
    let mut list: Vec<InstalledPack> = in_game.iter().filter(|p| !ask.remove.contains(&p.id) || held.contains(&p.id)).cloned().collect();

    // wilsjo2's files nothing needs any more, also ones an earlier change left.
    let ours: Vec<String> = w.recorded.values().filter(|r| r.1.starts_with(NVFP4_SOURCE) && r.0.to_ascii_lowercase().starts_with(NVFP4)).map(|r| r.0.clone()).collect();
    if !ours.is_empty() {
        let mut staying = list.clone();
        for sp in staged.packs.iter().filter(|sp| !staying.iter().any(|p| p.id == sp.id)).collect::<Vec<_>>() {
            staying.push(InstalledPack { id: sp.id.clone(), name: sp.name.clone(), kind: sp.kind, sha256: sp.sha256.clone() });
        }
        match nvfp4_needed(&w, ask, &staying, &new, &going)? {
            // worth saying only when something leaves the game
            Err(why) if !(taken.is_empty() && replaced.is_empty()) => w.pre.notes.push(format!("wilsjo2's nvfp4 files all stay: {}.", why)),
            Err(_) => {}
            Ok(needed) => {
                let used = |path: &str| needed.contains(&path.to_ascii_lowercase()[NVFP4.len()..]);
                let (texts, files): (Vec<String>, Vec<String>) = ours.into_iter().partition(|p| nvfp4::is_text(p));
                // his licence and our note stay as long as anything of his does
                let none_left = needed.is_empty() && files.iter().all(|p| !used(p));
                let unused = files.into_iter().filter(|p| !used(p)).chain(texts.into_iter().filter(|_| none_left));
                for path in unused {
                    if !coming.contains(&path.to_ascii_lowercase()) && paths::reparse_ancestor(&w.game_dir, &path).is_none() {
                        going.insert(path.to_ascii_lowercase());
                        gone.push((path, String::new()));
                    }
                }
                gone.sort_by_key(|g| g.0.to_ascii_lowercase());
            }
        }
    }

    let warnings = in_use_warnings(&w, &taken, &going);
    w.come(&new, choices)?;
    for (path, _) in &gone {
        w.take_out(path)?;
    }
    w.pre.warnings.extend(warnings);
    let own_lists: Vec<String> = w
        .pre
        .stays
        .iter()
        .filter_map(|l| match l.path.split('/').collect::<Vec<_>>()[..] {
            [_, k, set, file] if k.eq_ignore_ascii_case("nr_kernels") && file.eq_ignore_ascii_case("set.txt") && coming.contains(&l.path.to_ascii_lowercase()) => Some(set.to_string()),
            _ => None,
        })
        .collect();
    for set in own_lists {
        w.pre.warnings.push(format!("You keep your own set.txt of \"{}\". The set then runs with your list and may not work.", set));
    }

    for sp in &staged.packs {
        let prefix = format!("{}{}/", PACK_SOURCE, sp.id);
        // a pack none of whose files gets in (a linked folder, all kept) is not in the game
        if sp.kind == Kind::Builtin || w.next.entries.iter().any(|e| matches!(e, Entry::Add { source, .. } if source.starts_with(&prefix))) {
            list.retain(|p| p.id != sp.id);
            list.push(InstalledPack { id: sp.id.clone(), name: sp.name.clone(), kind: sp.kind, sha256: sp.sha256.clone() });
        }
    }
    // an older record stays one while what is in it cannot be told without the network
    w.next.packs = (w.m.packs.is_some() || !ask.offered.is_empty()).then_some(list);

    for p in taken.iter().filter(|p| p.kind == Kind::Kernels && !held.contains(&p.id)) {
        w.pre.notes.push(format!("If the release has its own version of \"{}\", it returns with the next Update.", p.name));
    }
    let other = w.pre.existing.iter().filter(|e| e.choice == Choice::Keep && e.path.to_ascii_lowercase().starts_with(NVFP4) && !nvfp4::is_text(&e.path)).count();
    if other > 0 {
        w.pre.warnings.push(format!("You keep other versions of {} of wilsjo2's nvfp4 files. The kernel sets that need them may not work.", other));
    }
    if let Some(link) = w.pre.left_out.first() {
        w.pre.warnings.push(format!("{} files of the extras are left out: {}.", w.pre.left_out.len(), link.reason));
    }
    w.finish()
}

/// What an update to the release in `staged` would change. Nothing on disk is touched.
pub fn preview(manifest_path: &Path, staged: &StagedPackage, to: &Target, choices: &HashMap<String, Choice>) -> Result<Preview> {
    Ok(work(manifest_path, staged, to, choices)?.preview)
}

/// What adding, taking out and replacing these packs would change. Nothing in the game folder is touched; `staged`
/// holds the unpacked packs (and wilsjo2's files), and gets the copies of the engine dll the new sets need.
pub fn extras_preview(manifest_path: &Path, staged: &StagedPackage, ask: &Extras, choices: &HashMap<String, Choice>) -> Result<Preview> {
    Ok(extras_work(manifest_path, staged, ask, choices)?.preview)
}

/// Do what `extras_preview` showed; see `apply`.
#[allow(clippy::too_many_arguments)]
pub fn extras_apply(
    manifest_path: &Path,
    app: &AppDirs,
    staged: &StagedPackage,
    ask: &Extras,
    choices: &HashMap<String, Choice>,
    token: &str,
    log: &Logger,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Option<String>> {
    commit(extras_work(manifest_path, staged, ask, choices)?, manifest_path, app, staged, token, log, progress)
}

/// Do what `preview` showed. `token` is the preview's; anything that changed since then is refused. Returns a note if
/// the update is in but some leftover could not be tidied away.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    manifest_path: &Path,
    app: &AppDirs,
    staged: &StagedPackage,
    to: &Target,
    choices: &HashMap<String, Choice>,
    token: &str,
    log: &Logger,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Option<String>> {
    commit(work(manifest_path, staged, to, choices)?, manifest_path, app, staged, token, log, progress)
}

/// The one way a change list is carried out: journal, swap, and either the new record or a roll back.
fn commit(w: Work, manifest_path: &Path, app: &AppDirs, staged: &StagedPackage, token: &str, log: &Logger, progress: &mut dyn FnMut(&Progress)) -> Result<Option<String>> {
    let Work { mut m, game_dir, ops, mut next, preview, bytes } = w;
    if preview.game_running {
        log.line("UPDATE_REFUSED", &game_dir.display().to_string(), "game is running");
        return Err(Error::GameRunning { exe: m.exe.clone() });
    }
    if preview.token != token {
        return Err(Error::Plan("The game's files changed while you were looking at the list. Please check the changes again.".into()));
    }
    if preview.up_to_date {
        return Ok(None);
    }
    space::need(&game_dir, bytes)?;
    for op in &ops {
        let target = paths::join(&game_dir, &op.path);
        if op.old.is_some() && op.aside.is_none() && fs::symlink_metadata(old_path(&target)).is_ok() {
            return Err(Error::Plan(format!("{}.f5old is in the way. Move it out of the game folder, then try again.", op.path)));
        }
    }
    // The default settings of the new release, for "Reset to preset". The old copy stays for a roll back.
    if let Some(f) = staged.files.iter().find(|f| f.zip_path.eq_ignore_ascii_case(INI)) {
        let p = staged.path_of(&f.zip_path);
        let stored = fs::read(&p).map_err(|e| Error::io("read staged ini", &p, e)).and_then(|b| store_default_ini(app, &b));
        if let Err(e) = stored {
            log.line("DEFAULTS_FAILED", INI, &e.to_string());
        }
    }
    log.line("UPDATE_START", &game_dir.display().to_string(), &format!("{} -> {}, {} files", m.release, next.release, ops.len()));
    let before = m.clone();
    m.version = 2;
    m.status = "updating".into();
    m.update = Some(Journal { committed: false, dirs_before: m.created_dirs.len(), ops: ops.clone() });
    m.save(manifest_path)?;

    let res = swap(&game_dir, manifest_path, &mut m, staged, &ops, log, progress).and_then(|_| {
        faults::point()?;
        next.created_dirs = m.created_dirs.clone();
        next.version = 2;
        next.status = "updating".into();
        next.update = Some(Journal { committed: true, ..m.update.clone().unwrap_or_default() });
        next.save(manifest_path)
    });
    if let Err(e) = res {
        log.line("UPDATE_FAILED", &game_dir.display().to_string(), &e.to_string());
        return match roll_back(&game_dir, manifest_path, &mut m, log) {
            Ok(()) => Err(Error::ApplyFailed { reason: e.to_string(), rolled_back: true }),
            Err(why) => {
                log.line("ROLLBACK_INCOMPLETE", &game_dir.display().to_string(), &why.to_string());
                Err(Error::ApplyFailed {
                    reason: format!("{} The old version could not be put back completely ({}). Close whatever uses the game folder, then press Update or Remove for this game.", e, why),
                    rolled_back: false,
                })
            }
        };
    }
    let release = next.release.clone();
    let done = faults::point().and_then(|_| tidy(&game_dir, manifest_path, &mut next, log));
    let path = manifest_path.display().to_string();
    if let Some(mut r) = registry::list(app).ok().and_then(|l| l.into_iter().find(|r| registry::same_place(&r.manifest_path, &path))) {
        r.release = release;
        if let Err(e) = registry::add(app, r) {
            log.line("REGISTRY_FAILED", "installs.json", &e.to_string());
        }
    }
    log.line("UPDATE_DONE", &game_dir.display().to_string(), &format!("was {}", before.release));
    match done {
        Ok(()) => Ok(None),
        Err(e) => {
            log.line("TIDY_FAILED", &game_dir.display().to_string(), &e.to_string());
            Ok(Some(format!("The change is in, but old files beside the new ones could not be deleted yet ({}). Opening Update or Extras for this game again tidies them away.", e)))
        }
    }
}

fn old_path(target: &Path) -> PathBuf {
    suffixed(target, ".f5old")
}
fn new_path(target: &Path) -> PathBuf {
    suffixed(target, ".f5new")
}
fn suffixed(target: &Path, suffix: &str) -> PathBuf {
    let mut n = target.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    n.push(suffix);
    target.with_file_name(n)
}

/// Where the file that is in the way of `op` waits.
fn aside_of(game_dir: &Path, op: &Op) -> PathBuf {
    match &op.aside {
        Some(rel) => paths::join(game_dir, rel),
        None => old_path(&paths::join(game_dir, &op.path)),
    }
}

/// Write the new files beside their targets, then swap them in.
fn swap(game_dir: &Path, manifest_path: &Path, m: &mut Manifest, staged: &StagedPackage, ops: &[Op], log: &Logger, progress: &mut dyn FnMut(&Progress)) -> Result<()> {
    let total = ops.iter().filter(|o| o.new.is_some()).count() + ops.len();
    let mut done = 0;
    let mut tick = |tag: &str, path: &str| {
        done += 1;
        progress(&Progress { done, total, tag: tag.into(), path: path.to_string() });
    };
    for op in ops {
        faults::point()?;
        // a file that returns from the backup folder needs its folder too
        for rel in op.new.as_ref().or(op.restore.as_ref()).map(|_| &op.path).into_iter().chain(op.aside.as_ref()) {
            ensure_parents(game_dir, m, rel, &mut |m| m.save(manifest_path))?;
        }
        if let Some(rel) = &op.aside {
            write_readme(game_dir, rel, README)?;
        }
        if let Some(sha) = &op.new {
            let part = new_path(&paths::join(game_dir, &op.path));
            let _ = fs::remove_file(&part); // left by an earlier crash
            copy_hashed(&staged.path_of(&op.source), &part, sha, &op.path, None)?;
            tick("COPY", &op.path);
        }
    }
    for op in ops {
        faults::point()?;
        let target = paths::join(game_dir, &op.path);
        if paths::reparse_ancestor(game_dir, &op.path).is_some() {
            return Err(Error::Apply(format!("{} is below a link now", op.path)));
        }
        if let Some(old) = &op.old {
            // the last look before it moves: somebody may have written it since the list was made
            if &sha256_file(&target).map_err(|e| locked(e, &op.path))? != old {
                return Err(Error::Apply(format!("{} changed while the change ran", op.path)));
            }
            let aside = aside_of(game_dir, op);
            paths::rename_no_replace(&target, &aside).map_err(|e| locked(Error::io("move aside", &target, e), &op.path))?;
        }
        faults::point()?;
        let tag = if op.new.is_some() {
            paths::rename_no_replace(&new_path(&target), &target).map_err(|e| locked(Error::io("put in place", &target, e), &op.path))?;
            if op.old.is_some() { "UPDATE" } else { "ADD" }
        } else {
            if let Some(b) = &op.restore {
                let from = paths::join(game_dir, b);
                paths::rename_no_replace(&from, &target).map_err(|e| locked(Error::io("put back", &target, e), &op.path))?;
            }
            if op.restore.is_some() { "RESTORE" } else { "DELETE" }
        };
        log.line(tag, &op.path, &op.aside.as_ref().map(|a| format!("old file -> {}", a)).unwrap_or_default());
        tick(tag, &op.path);
    }
    Ok(())
}

/// Put every file of a half-done update back and forget the update. Works from any point the swap can stop at, and
/// again after it was itself interrupted.
fn roll_back(game_dir: &Path, manifest_path: &Path, m: &mut Manifest, log: &Logger) -> Result<()> {
    let Some(journal) = m.update.clone() else { return Ok(()) };
    for op in journal.ops.iter().rev() {
        if paths::reparse_ancestor(game_dir, &op.path).is_some() {
            continue; // never moved through a link
        }
        let target = paths::join(game_dir, &op.path);
        let part = new_path(&target);
        if fs::symlink_metadata(&part).is_ok() {
            paths::retry(|| fs::remove_file(&part)).map_err(|e| locked(Error::io("delete", &part, e), &op.path))?;
        }
        let here = || -> Result<Option<String>> { Ok(on_disk(game_dir, &op.path)?.map(|d| d.0)) };
        // the game's own file that went back under its name returns to the backup folder
        if let Some(rel) = &op.restore {
            let sha = m.entries.iter().find_map(|e| match e {
                Entry::Backup { backup_path, sha256, .. } if backup_path == rel => Some(sha256.clone()),
                _ => None,
            });
            let from = paths::join(game_dir, rel);
            // Ours can be byte for byte the same as the game's own: only after ours moved aside is this the game's.
            let reached = op.old.is_none() || fs::symlink_metadata(aside_of(game_dir, op)).is_ok();
            if reached && sha.is_some() && here()? == sha {
                if fs::symlink_metadata(&from).is_ok() {
                    paths::retry(|| fs::remove_file(&target)).map_err(|e| locked(Error::io("delete", &target, e), &op.path))?; // still there too
                } else {
                    paths::rename_no_replace(&target, &from).map_err(|e| locked(Error::io("move back to the backup folder", &target, e), &op.path))?;
                }
            }
        }
        let aside = aside_of(game_dir, op);
        if op.old.is_some() && fs::symlink_metadata(&aside).is_ok_and(|md| md.is_file() && !paths::is_reparse(&md)) {
            if let Some(now) = here()? {
                if Some(&now) == op.new.as_ref() || Some(&now) == op.old.as_ref() {
                    paths::retry(|| fs::remove_file(&target)).map_err(|e| locked(Error::io("delete", &target, e), &op.path))?;
                } else {
                    // somebody else's file is there now: it is kept beside
                    let kept = kept_name(&target);
                    paths::rename_no_replace(&target, &kept).map_err(|e| locked(Error::io("keep", &target, e), &op.path))?;
                    let name = kept.file_name().unwrap_or_default().to_string_lossy();
                    log.line("KEEP", &op.path, &format!("written during the change, kept as {}", name));
                }
            }
            paths::rename_no_replace(&aside, &target).map_err(|e| locked(Error::io("put back", &target, e), &op.path))?;
        } else if op.old.is_none() && op.restore.is_none() && here()?.is_some() && here()? == op.new {
            paths::retry(|| fs::remove_file(&target)).map_err(|e| locked(Error::io("delete", &target, e), &op.path))?;
        }
        faults::point()?;
    }
    // Folders made for the update.
    let made: Vec<String> = m.created_dirs.split_off(journal.dirs_before.min(m.created_dirs.len()));
    let left = remove_empty(game_dir, made);
    m.created_dirs.extend(left);
    m.version = 1;
    m.status = "complete".into();
    m.update = None;
    m.save(manifest_path)?;
    log.line("ROLLBACK_DONE", &game_dir.display().to_string(), "");
    Ok(())
}

/// Remove the folders of `dirs` that are empty (deepest first); returns those that stay.
fn remove_empty(game_dir: &Path, dirs: Vec<String>) -> Vec<String> {
    let mut left: Vec<String> = Vec::new();
    for d in dirs.into_iter().rev() {
        let full = paths::join(game_dir, &d);
        if paths::reparse_ancestor(game_dir, &d).is_some() || paths::path_is_reparse(&full) {
            left.push(d);
            continue;
        }
        // a backup stamp folder with nothing but our note in it
        let note = full.join("README.txt");
        let only_note = d.matches('/').count() == 1
            && d.to_ascii_lowercase().starts_with("optiscaler-f5 backup/")
            && fs::read_dir(&full).is_ok_and(|rd| rd.flatten().all(|e| e.file_name() == "README.txt"));
        if only_note {
            let _ = fs::remove_file(&note);
        }
        if fs::symlink_metadata(&full).is_ok() && fs::remove_dir(&full).is_err() {
            left.push(d);
        }
    }
    left.reverse();
    left
}

/// Everything is in: delete the old files that waited, and end the journal.
fn tidy(game_dir: &Path, manifest_path: &Path, m: &mut Manifest, log: &Logger) -> Result<()> {
    let Some(journal) = m.update.clone() else { return Ok(()) };
    let mut emptied = HashSet::new();
    for op in &journal.ops {
        faults::point()?;
        if op.old.is_some() && op.aside.is_none() && paths::reparse_ancestor(game_dir, &op.path).is_none() {
            let old = old_path(&paths::join(game_dir, &op.path));
            if fs::symlink_metadata(&old).is_ok() {
                delete_file(&old).map_err(|e| Error::io("delete", &old, e))?;
            }
        }
        if op.new.is_none() && op.restore.is_none() {
            let parts: Vec<&str> = op.path.split('/').collect();
            for n in 1..parts.len() {
                emptied.insert(parts[..n].join("/").to_ascii_lowercase());
            }
        }
    }
    // Folders of ours that the update emptied go too.
    let (gone, mut keep): (Vec<String>, Vec<String>) = m.created_dirs.drain(..).partition(|d| emptied.contains(&d.to_ascii_lowercase()));
    keep.extend(remove_empty(game_dir, gone));
    keep.sort_by_key(|d| d.matches('/').count()); // parents before children, as Remove expects
    m.created_dirs = keep;
    m.version = 1;
    m.status = "complete".into();
    m.update = None;
    m.save(manifest_path)?;
    log.line("UPDATE_TIDY", &game_dir.display().to_string(), "");
    Ok(())
}

/// Delete, also a file somebody marked read-only.
fn delete_file(p: &Path) -> std::io::Result<()> {
    paths::retry(|| fs::remove_file(p)).or_else(|e| {
        let mut perm = fs::metadata(p)?.permissions();
        if !perm.readonly() {
            return Err(e);
        }
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(p, perm)?;
        fs::remove_file(p)
    })
}

/// What `recover` did.
#[derive(Serialize, Clone, Debug)]
pub struct Recovered {
    /// All new files had been in, so the update was finished; otherwise it was undone.
    pub finished: bool,
    /// The release the game has now.
    pub release: String,
}

/// Put a half-done update right: back to the old version, or, if all new files were in, just tidy up. None if there
/// was none.
pub fn recover(manifest_path: &Path, app: &AppDirs, log: &Logger) -> Result<Option<Recovered>> {
    let mut m = Manifest::load(manifest_path)?;
    let Some(committed) = m.update.as_ref().map(|u| u.committed) else { return Ok(None) };
    let game_dir = Manifest::game_dir_of(manifest_path)?;
    if paths::exe_is_running(&game_dir.join(&m.exe)) {
        return Err(Error::GameRunning { exe: m.exe.clone() });
    }
    log.line("RECOVER", &game_dir.display().to_string(), if committed { "tidy" } else { "roll back" });
    if committed {
        tidy(&game_dir, manifest_path, &mut m, log)?;
        let path = manifest_path.display().to_string();
        if let Some(mut r) = registry::list(app).ok().and_then(|l| l.into_iter().find(|r| registry::same_place(&r.manifest_path, &path))) {
            r.release = m.release.clone();
            let _ = registry::add(app, r);
        }
    } else {
        roll_back(&game_dir, manifest_path, &mut m, log)?;
    }
    Ok(Some(Recovered { finished: committed, release: m.release.clone() }))
}
