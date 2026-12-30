//! Update an installed game to another release. The new release's files are compared with the install record and with
//! what is on disk, shown as a change list (`preview`), and then applied (`apply`).
//!
//! What is never touched: the player's OptiScaler.ini (it only goes in when there is none), the Neural Rendering file,
//! files of optional packs (apart from a kernel set's `nr_engine.dll`, which is always the release's) and anything the
//! release does not bring and the setup did not put there.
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
use crate::manifest::{Entry, Journal, Manifest, Op, BACKUP_DIR};
use crate::mapping::{map_entry, Mapped, NVFP4_SOURCE, PACK_SOURCE, RUNTIME_SOURCE};
use crate::package::{StagedFile, StagedPackage};
use crate::plan::{engine_set, free_stamp, hand_added_set, Choice, Existing, Skipped};
use crate::progress::Progress;
use crate::remove::kept_name;
use crate::settings::{faults, store_default_ini};
use crate::{paths, registry, space};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const INI: &str = "OptiScaler.ini";
/// The DLSS frame generation files; not every release is built with them.
const STREAMLINE: &str = "optiscaler/streamline/";

const README: &str = "OptiScaler-F5 Setup moved these files here while it updated OptiScaler-F5.\r\n\r\nFiles the game had itself come back with OptiScaler-F5 Setup > Installed games > Remove. A file you had changed stays here; copy it back by hand if you want it.\r\n";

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
        Ok(_) => Err(Error::Plan(format!("{} exists and is a folder or link, not a file; it is left alone, so the game cannot be updated", rel))),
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

fn work(manifest_path: &Path, staged: &StagedPackage, to: &Target, choices: &HashMap<String, Choice>) -> Result<Work> {
    let m = Manifest::load(manifest_path)?;
    let game_dir = Manifest::game_dir_of(manifest_path)?;
    if m.unfinished() {
        return Err(Error::Plan(m.not_ready()));
    }
    let proxy = m.proxy_name.clone();

    // What the new release brings, by path in the game.
    let mut left_out = Vec::new();
    let mut new: Vec<(String, &StagedFile)> = Vec::new();
    for f in &staged.files {
        let Mapped::Install(dest) = map_entry(&f.zip_path, &proxy) else { continue };
        if dest.eq_ignore_ascii_case(crate::runtime::FILE) {
            continue;
        }
        match paths::reparse_ancestor(&game_dir, &dest) {
            Some(link) => left_out.push(Skipped { path: dest, reason: format!("\"{}\" in the game folder is a junction or link; files are not written through it", link) }),
            None => new.push((dest, f)),
        }
    }
    if !new.iter().any(|n| n.0 == proxy) {
        return Err(Error::Plan("the release zip has no OptiScaler.dll".into()));
    }
    new.sort_by_key(|n| n.0.to_ascii_lowercase());
    if let Some(w) = new.windows(2).find(|w| w[0].0.eq_ignore_ascii_case(&w[1].0)) {
        return Err(Error::Plan(format!("the release would put two files at {}", w[0].0)));
    }

    let recorded = adds(&m);
    let hashes: HashMap<String, String> = m.expected_hashes().into_iter().map(|(p, h, _)| (p.to_ascii_lowercase(), h)).collect();
    // A kernel set the player or a pack added to: its engine dll still follows the release.
    let engines: Vec<(&str, &StagedFile)> = new.iter().filter_map(|n| Some((engine_set(&n.0)?, n.1))).collect();
    let all_alike = engines.windows(2).all(|w| w[0].1.sha256 == w[1].1.sha256);
    let brought: HashSet<String> = new.iter().map(|n| n.0.to_ascii_lowercase()).collect();
    let mut extra_engines: Vec<(String, &StagedFile)> = Vec::new();
    for (key, (path, _)) in &recorded {
        let Some(set) = engine_set(path) else { continue };
        if brought.contains(key) || paths::reparse_ancestor(&game_dir, path).is_some() {
            continue;
        }
        // only a set that stays: one a pack brought (nvfp4 files go to OptiScaler/nvfp4, not into a set)
        let folder = format!("optiscaler/nr_kernels/{}/", set.to_ascii_lowercase());
        let stays = recorded.iter().any(|(k, (_, source))| k.starts_with(&folder) && !from_release(source));
        let engine = engines.iter().find(|e| e.0.eq_ignore_ascii_case(set)).or_else(|| engines.first().filter(|_| all_alike));
        if let (true, Some((_, f))) = (stays, engine) {
            extra_engines.push((path.clone(), f));
        }
    }
    new.extend(extra_engines);
    new.sort_by_key(|n| n.0.to_ascii_lowercase());

    let mut next = m.clone();
    let mut ops: Vec<Op> = Vec::new();
    let mut pre = Preview {
        from: m.release.clone(),
        to: to.release.to_string(),
        older: older(&m.release, to.release),
        update: Vec::new(),
        add: Vec::new(),
        delete: Vec::new(),
        restore: Vec::new(),
        backup: Vec::new(),
        missing: Vec::new(),
        stays: Vec::new(),
        existing: Vec::new(),
        left_out,
        warnings: Vec::new(),
        up_to_date: false,
        game_running: paths::exe_is_running(&game_dir.join(&m.exe)),
        token: String::new(),
    };
    let dests: Vec<(String, String, String, u64)> = new.iter().map(|(d, f)| (d.clone(), f.zip_path.clone(), f.sha256.clone(), f.size)).collect();
    let mut kept: Vec<String> = Vec::new();
    let mut stamp: Option<String> = None;
    let mut in_backup = |rel: &str| -> Result<String> {
        if stamp.is_none() {
            stamp = Some(free_stamp(&game_dir)?);
        }
        Ok(format!("{}/{}/{}", BACKUP_DIR, stamp.as_deref().unwrap_or_default(), rel))
    };
    let drop_add = |next: &mut Manifest, path: &str| {
        next.entries.retain(|e| !matches!(e, Entry::Add { path: p, .. } | Entry::IniSet { path: p, .. } if p.eq_ignore_ascii_case(path)));
    };

    for (path, f) in &new {
        let key = path.to_ascii_lowercase();
        let add = Entry::Add { path: path.clone(), sha256: f.sha256.clone(), size: f.size, source: f.zip_path.clone() };
        let ours = recorded.get(&key);
        // The player's settings file: only when there is none.
        if path.eq_ignore_ascii_case(INI) {
            if fs::symlink_metadata(game_dir.join(INI)).is_ok() {
                continue;
            }
            drop_add(&mut next, path);
            next.entries.push(add);
            ops.push(Op { path: path.clone(), new: Some(f.sha256.clone()), source: f.zip_path.clone(), ..Op::default() });
            pre.add.push(path.clone());
            continue;
        }
        // A pack's file stays the pack's, apart from a set's engine dll.
        if let Some((_, source)) = ours {
            if !from_release(source) && engine_set(path).is_none() {
                continue;
            }
        }
        let disk = on_disk(&game_dir, path)?;
        // The game's own file, put back by hand: its old backup entry is void and it counts as not ours.
        let put_back = disk.as_ref().is_some_and(|(sha, _)| {
            m.entries.iter().any(|e| matches!(e, Entry::Backup { path: p, sha256, backup_path, .. }
                if p.eq_ignore_ascii_case(path) && sha256 == sha && fs::symlink_metadata(paths::join(&game_dir, backup_path)).is_err()))
        });
        if put_back {
            next.entries.retain(|e| !matches!(e, Entry::Backup { path: p, .. } if p.eq_ignore_ascii_case(path)));
            drop_add(&mut next, path);
        }
        let want = hashes.get(&key).filter(|_| ours.is_some() && !put_back);
        match (want, disk) {
            (Some(want), Some((now, _))) => {
                if now == f.sha256 {
                    if *want != now {
                        drop_add(&mut next, path);
                        next.entries.push(add);
                    }
                    continue;
                }
                let mut op = Op { path: path.clone(), old: Some(now.clone()), new: Some(f.sha256.clone()), source: f.zip_path.clone(), ..Op::default() };
                if now == *want {
                    pre.update.push(path.clone());
                } else {
                    op.aside = Some(in_backup(path)?);
                    pre.update.push(path.clone());
                    pre.backup.push(Line { path: path.clone(), why: "you changed it; it stays in the backup folder".into() });
                }
                ops.push(op);
                drop_add(&mut next, path);
                next.entries.push(add);
            }
            (Some(_), None) => {
                ops.push(Op { path: path.clone(), new: Some(f.sha256.clone()), source: f.zip_path.clone(), ..Op::default() });
                pre.add.push(path.clone());
                pre.missing.push(path.clone());
                drop_add(&mut next, path);
                next.entries.push(add);
            }
            (None, None) => {
                ops.push(Op { path: path.clone(), new: Some(f.sha256.clone()), source: f.zip_path.clone(), ..Op::default() });
                pre.add.push(path.clone());
                next.entries.push(add);
            }
            (None, Some((now, crc32))) => {
                // Without a list of what was kept at install, keeping is the safe default.
                let was_kept = m.kept.as_ref().is_none_or(|k| k.iter().any(|k| k.eq_ignore_ascii_case(path)));
                let choice = choices.get(path).copied().unwrap_or_else(|| {
                    if put_back || !(was_kept || hand_added_set(&game_dir, path, &dests)) {
                        Choice::default_for(path)
                    } else {
                        Choice::Keep
                    }
                });
                pre.existing.push(Existing { path: path.clone(), choice, sha256: now.clone(), is_proxy: path.eq_ignore_ascii_case(&proxy) });
                if choice == Choice::Keep {
                    kept.push(path.clone());
                    if now != f.sha256 {
                        pre.stays.push(Line { path: path.clone(), why: "your own file is kept".into() });
                    }
                    continue;
                }
                let mut op = Op { path: path.clone(), old: Some(now.clone()), new: Some(f.sha256.clone()), source: f.zip_path.clone(), ..Op::default() };
                let to = in_backup(path)?;
                // A second backup entry for one path could not be put back by Remove: such a file stays in the backup.
                let first = !next.entries.iter().any(|e| matches!(e, Entry::Backup { path: p, .. } if p.eq_ignore_ascii_case(path)));
                if first {
                    next.entries.push(Entry::Backup { path: path.clone(), backup_path: to.clone(), crc32, sha256: now });
                }
                pre.backup.push(Line { path: path.clone(), why: if first { "there already; Remove puts it back".into() } else { "there already; it stays in the backup folder".into() } });
                op.aside = Some(to);
                ops.push(op);
                pre.add.push(path.clone());
                next.entries.push(add);
            }
        }
    }

    // Ours from an earlier release that the new one does not have.
    let in_release: HashSet<String> = new.iter().map(|n| n.0.to_ascii_lowercase()).chain(pre.left_out.iter().map(|s| s.path.to_ascii_lowercase())).collect();
    let mut gone: Vec<&(String, String)> = recorded.iter().filter(|(k, (_, s))| !in_release.contains(*k) && from_release(s)).map(|r| r.1).collect();
    gone.sort_by_key(|g| g.0.to_ascii_lowercase());
    // A release built without them says nothing about them: the ones in the game stay, still ours to remove.
    let no_streamline = !in_release.iter().any(|p| p.starts_with(STREAMLINE));
    for (path, _) in gone {
        let key = path.to_ascii_lowercase();
        if path.eq_ignore_ascii_case(INI) || path.eq_ignore_ascii_case(crate::runtime::FILE) || paths::reparse_ancestor(&game_dir, path).is_some() {
            continue;
        }
        // part of a set that a pack also brought: the set stays whole
        if let Some(set) = engine_set(path) {
            let folder = format!("optiscaler/nr_kernels/{}/", set.to_ascii_lowercase());
            if recorded.iter().any(|(k, (_, s))| k.starts_with(&folder) && !from_release(s)) {
                continue;
            }
        }
        let disk = on_disk(&game_dir, path)?;
        if no_streamline && key.starts_with(STREAMLINE) {
            if disk.is_some() {
                pre.stays.push(Line { path: path.clone(), why: "this release does not bring it".into() });
            }
            continue;
        }
        if disk.as_ref().is_some_and(|d| Some(&d.0) != hashes.get(&key)) {
            pre.stays.push(Line { path: path.clone(), why: "not in the new release, but you changed it".into() });
            continue;
        }
        let original = m.entries.iter().rev().find_map(|e| match e {
            Entry::Backup { path: p, backup_path, .. } if p.eq_ignore_ascii_case(path) => Some(backup_path.clone()),
            _ => None,
        });
        let had_original = original.is_some();
        let original = match original {
            Some(b) if fs::symlink_metadata(paths::join(&game_dir, &b)).is_ok_and(|m| m.is_file()) && paths::reparse_ancestor(&game_dir, &b).is_none() => Some(b),
            _ => None,
        };
        drop_add(&mut next, path);
        if let Some(b) = &original {
            next.entries.retain(|e| !matches!(e, Entry::Backup { backup_path, .. } if backup_path == b));
            pre.restore.push(path.clone());
        }
        if disk.is_some() {
            pre.delete.push(path.clone());
            if had_original && original.is_none() {
                pre.warnings.push(format!("{} is taken out. The game's own file from before is no longer in the backup folder, so it cannot be put back.", path));
            }
        }
        if disk.is_some() || original.is_some() {
            ops.push(Op { path: path.clone(), old: disk.map(|d| d.0), restore: original, ..Op::default() });
        }
    }

    // Choices for files that are no longer in question stay remembered.
    let asked: HashSet<String> = pre.existing.iter().map(|e| e.path.to_ascii_lowercase()).collect();
    for k in m.kept.iter().flatten() {
        if !asked.contains(&k.to_ascii_lowercase()) {
            kept.push(k.clone());
        }
    }
    next.kept = Some(kept);
    next.release = to.release.to_string();
    next.release_sha256 = to.sha256.map(str::to_string);
    if let Some(ini) = staged.files.iter().find(|f| f.zip_path.eq_ignore_ascii_case(INI)) {
        next.default_ini = Some(ini.sha256.clone());
    }
    if let Some(link) = pre.left_out.first() {
        pre.warnings.push(format!("{} files of the new release are left out: {}.", pre.left_out.len(), link.reason));
    }
    if pre.existing.iter().any(|e| e.is_proxy && e.choice == Choice::Keep) {
        pre.warnings.push(format!("{} is your own file and stays, so the game does not load OptiScaler-F5.", proxy));
    }
    // The same files under another name or from another zip still move the record.
    let same_release = next.release.eq_ignore_ascii_case(&m.release) && m.release_sha256.as_ref().zip(next.release_sha256.as_ref()).is_none_or(|(a, b)| a.eq_ignore_ascii_case(b));
    pre.up_to_date = ops.is_empty() && next.entries == m.entries && next.default_ini == m.default_ini && same_release;
    next.check()?;
    // What was shown, without the backup folder's name: that holds the time, which moves on between the two calls.
    let shown = serde_json::to_string(&(&game_dir, &pre.update, &pre.add, &pre.delete, &pre.restore, &pre.backup, &pre.existing, &next.release, &next.default_ini))
        .and_then(|a| Ok(a + &serde_json::to_string(&ops.iter().map(|o| (&o.path, &o.old, &o.new, o.aside.is_some(), o.restore.is_some())).collect::<Vec<_>>())?))
        .map_err(|e| Error::Apply(e.to_string()))?;
    pre.token = sha256_bytes(shown.as_bytes());
    Ok(Work { m, game_dir, ops, next, preview: pre })
}

/// What an update to the release in `staged` would change. Nothing on disk is touched.
pub fn preview(manifest_path: &Path, staged: &StagedPackage, to: &Target, choices: &HashMap<String, Choice>) -> Result<Preview> {
    Ok(work(manifest_path, staged, to, choices)?.preview)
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
    let w = work(manifest_path, staged, to, choices)?;
    let Work { mut m, game_dir, ops, mut next, preview } = w;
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
    let sizes: HashMap<&str, u64> = staged.files.iter().map(|f| (f.zip_path.as_str(), f.size)).collect();
    space::need(&game_dir, ops.iter().filter(|o| o.new.is_some()).filter_map(|o| sizes.get(o.source.as_str())).sum())?;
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
    log.line("UPDATE_START", &game_dir.display().to_string(), &format!("{} -> {}, {} files", m.release, to.release, ops.len()));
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
            Ok(Some(format!("The update is in, but old files beside the new ones could not be deleted yet ({}). Pressing Update again tidies them away.", e)))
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
                return Err(Error::Apply(format!("{} changed while the update ran", op.path)));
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
                    log.line("KEEP", &op.path, &format!("written during the update, kept as {}", name));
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
