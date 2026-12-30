//! Build the list of changes (the Plan) from a game folder and a staged package. Nothing on disk is changed here.
use crate::error::{Error, Result};
use crate::hashing::{hash_file, sha256_bytes};
use crate::log::{local_now, stamp_name};
use crate::manifest::{Entry, InstalledPack, BACKUP_DIR, MANIFEST_NAME};
use crate::mapping::{check_proxy, map_entry, map_pack, Mapped, NVFP4_SOURCE, PACK_SOURCE};
use crate::package::{StagedFile, StagedPackage};
use crate::packs::Kind;
use crate::{ini, paths};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// What to do with a file the release would write but that already exists in the game folder.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    /// Move the existing file into the backup folder and install ours.
    Replace,
    /// Leave the existing file; ours is not installed and the install record never mentions it.
    Keep,
}

impl Choice {
    /// What the player gets unless they choose: replace, except the player's own OptiScaler.ini.
    pub fn default_for(path: &str) -> Choice {
        if path.eq_ignore_ascii_case("OptiScaler.ini") { Choice::Keep } else { Choice::Replace }
    }
}

/// A file the release would write that is already there, and what the plan does with it.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Existing {
    pub path: String,
    pub choice: Choice,
    pub sha256: String,
    /// The file the game loads OptiScaler-F5 under: keeping it means OptiScaler-F5 will not load.
    pub is_proxy: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct IniSetting {
    pub section: String,
    pub key: String,
    pub value: String,
}

/// A file the zip has that we will not install, and why (shown to the player).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Plan {
    pub game_dir: PathBuf,
    /// File name of the game exe (the manifest sits beside it).
    pub exe: String,
    pub proxy_name: String,
    /// Release label for the manifest and the list, e.g. the zip's file name.
    pub release: String,
    /// Of the release zip, when it was downloaded from GitHub; the record keeps it, to tell "up to date".
    #[serde(default)]
    pub release_sha256: Option<String>,
    /// Files that exist already and would be overwritten, with the choice the plan was built from.
    #[serde(default)]
    pub existing: Vec<Existing>,
    /// In run order: all Backups, then all Adds, then all IniSets.
    pub entries: Vec<Entry>,
    /// Zip files that are not part of the game install (documentation, old scripts, ...).
    pub not_installed: Vec<Skipped>,
    /// Zip files that would have been installed but cannot be: they sit below a junction or link in the game folder.
    pub left_out: Vec<Skipped>,
    /// Plain sentences to show before the player confirms (for example an unusual game folder).
    pub warnings: Vec<String>,
    /// The optional packs that go in, for the record.
    #[serde(default)]
    pub packs: Vec<InstalledPack>,
}

/// Refuse folders an installer must never write into and warn about odd ones. `windir` / `profile` are the
/// Windows folder and the user profile root (passed in so tests can use fixtures).
pub fn judge_game_dir(dir: &Path, windir: Option<&Path>, profile: Option<&Path>) -> Result<Vec<String>> {
    let norm = |p: &Path| strip_verbatim(p.to_path_buf()).to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let d = norm(dir);
    let under = |base: &str| d == base || d.starts_with(&format!("{}\\", base));
    if let Some(w) = windir {
        let w = norm(w);
        if !w.is_empty() && under(&w) {
            return Err(Error::Refused("This folder belongs to Windows itself. OptiScaler-F5 will not be put there.".into()));
        }
    }
    let mut warnings = Vec::new();
    if let Some(p) = profile {
        let p = norm(p);
        if !p.is_empty() {
            if d == p {
                return Err(Error::Refused("This is your user folder, not a game folder. Please pick the game's own exe.".into()));
            }
            for name in ["downloads", "desktop"] {
                if under(&format!("{}\\{}", p, name)) {
                    warnings.push(format!("This game is in your {} folder. Files placed there can be cleaned up by other programs; a proper game folder is a safer place.", name));
                }
            }
        }
    }
    if d.len() <= 2 && d.ends_with(':') {
        return Err(Error::Refused("This is the root of a drive, not a game folder.".into()));
    }
    Ok(warnings)
}

impl Plan {
    /// `exe` is the full path of the game's exe; its folder is the game folder.
    pub fn build(exe: &Path, staged: &StagedPackage, proxy: &str, ini_settings: &[IniSetting], release: &str) -> Result<Plan> {
        Self::build_inner(exe, staged, proxy, ini_settings, release, &HashMap::new(), false)
    }

    /// Like `build`, with the player's choices for existing files (path -> Replace / Keep). A file without a
    /// choice gets `Choice::default_for`.
    pub fn build_with(
        exe: &Path,
        staged: &StagedPackage,
        proxy: &str,
        ini_settings: &[IniSetting],
        release: &str,
        choices: &HashMap<String, Choice>,
    ) -> Result<Plan> {
        Self::build_inner(exe, staged, proxy, ini_settings, release, choices, true)
    }

    fn build_inner(
        exe: &Path,
        staged: &StagedPackage,
        proxy: &str,
        ini_settings: &[IniSetting],
        release: &str,
        choices: &HashMap<String, Choice>,
        use_defaults: bool,
    ) -> Result<Plan> {
        let proxy = check_proxy(proxy)?;
        let exe_name = exe
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::Plan("the game exe path has no file name".into()))?
            .to_string();
        if !exe_name.to_ascii_lowercase().ends_with(".exe") {
            return Err(Error::Plan("please pick the game's .exe file".into()));
        }
        let exe_meta = fs::metadata(exe).map_err(|e| Error::io("find the game exe", exe, e))?;
        if !exe_meta.is_file() {
            return Err(Error::Plan("the game exe is not a file".into()));
        }
        let game_dir = fs::canonicalize(exe.parent().ok_or_else(|| Error::Plan("exe has no folder".into()))?)
            .map_err(|e| Error::io("open the game folder", exe, e))?;
        let game_dir = strip_verbatim(game_dir);
        let windir = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")).map(PathBuf::from);
        let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
        let warnings = judge_game_dir(&game_dir, windir.as_deref(), profile.as_deref())?;
        let manifest = game_dir.join(MANIFEST_NAME);
        if fs::symlink_metadata(&manifest).is_ok() {
            return Err(Error::AlreadyInstalled { manifest_path: manifest.display().to_string() });
        }
        // Installing the proxy needs a name that is not the game's own exe.
        if proxy.eq_ignore_ascii_case(&exe_name) {
            return Err(Error::Plan("the proxy name is the same as the game exe".into()));
        }

        let mut dests: Vec<(String, String, String, u64)> = Vec::new(); // (dest, source, sha, size)
        let mut not_installed = Vec::new();
        let mut left_out = Vec::new();
        let mut pack_links: HashMap<&str, String> = HashMap::new(); // pack id -> the link that left files of it out
        let mut nvfp4_link = None;
        for f in &staged.files {
            let pack = match f.zip_path.strip_prefix(PACK_SOURCE).and_then(|r| r.split_once('/')) {
                Some((id, path)) => Some((
                    staged.packs.iter().find(|p| p.id == id).ok_or_else(|| Error::Plan(format!("unknown pack in {}", f.zip_path)))?,
                    path,
                )),
                None => None,
            };
            let mapped = match pack {
                Some((p, path)) => map_pack((p.kind == Kind::Kernels).then_some(p.name.as_str()), path)
                    .map(Mapped::Install)
                    .ok_or_else(|| Error::Plan(format!("the pack {} may not bring {}", p.name, path)))?,
                None => match f.zip_path.strip_prefix(NVFP4_SOURCE) {
                    Some(dest) => Mapped::Install(dest.to_string()),
                    None => map_entry(&f.zip_path, proxy),
                },
            };
            match mapped {
                Mapped::Install(dest) => {
                    if let Some(link) = paths::reparse_ancestor(&game_dir, &dest) {
                        if let Some((p, _)) = pack {
                            pack_links.insert(p.id.as_str(), link.clone());
                        } else if f.zip_path.starts_with(NVFP4_SOURCE) {
                            nvfp4_link = Some(link.clone());
                        }
                        left_out.push(Skipped {
                            path: dest,
                            reason: format!("\"{}\" in the game folder is a junction or link; files are not written through it", link),
                        });
                    } else {
                        dests.push((dest, f.zip_path.clone(), f.sha256.clone(), f.size));
                    }
                }
                Mapped::Skip(reason) => not_installed.push(Skipped { path: f.zip_path.clone(), reason: reason.to_string() }),
            }
        }
        for name in &staged.skipped {
            if let Mapped::Skip(reason) = map_entry(name, proxy) {
                not_installed.push(Skipped { path: name.clone(), reason: reason.to_string() });
            }
        }
        // A kernels pack wins over the release's file of the same path (the set list that names what the pack adds).
        // Its files can only be in its own set's folder; every other double destination stays an error.
        let of_kernel_pack: HashSet<String> = dests
            .iter()
            .filter(|d| staged.packs.iter().any(|p| p.kind == Kind::Kernels && d.1.starts_with(&format!("{}{}/", PACK_SOURCE, p.id))))
            .map(|d| d.0.to_ascii_lowercase())
            .collect();
        dests.retain(|d| d.1.starts_with(PACK_SOURCE) || !of_kernel_pack.contains(&d.0.to_ascii_lowercase()));
        let mut warnings = warnings;
        for p in &staged.packs {
            if let Some(link) = pack_links.get(p.id.as_str()) {
                let prefix = format!("{}{}/", PACK_SOURCE, p.id);
                let what = if dests.iter().any(|d| d.1.starts_with(&prefix)) { "Only partly installed" } else { "Not installed" };
                warnings.push(format!("{}: {}. \"{}\" in the game folder is a junction or link, and files are never written through it.", what, p.name, link));
            }
        }
        if let Some(link) = nvfp4_link {
            warnings.push(format!("Not installed: wilsjo2's nvfp4 files. \"{}\" in the game folder is a junction or link, and files are never written through it.", link));
        }
        dests.sort_by_key(|d| d.0.to_ascii_lowercase());
        // A kernel set's engine dll is the release's own where it has one: a pack's may be older.
        let engines: Vec<(&str, &StagedFile)> = staged.files.iter().filter(|f| !f.zip_path.starts_with(PACK_SOURCE)).filter_map(|f| Some((engine_set(&f.zip_path)?, f))).collect();
        let all_alike = engines.windows(2).all(|w| w[0].1.sha256 == w[1].1.sha256);
        for d in dests.iter_mut().filter(|d| d.1.starts_with(PACK_SOURCE)) {
            let Some(set) = engine_set(&d.0) else { continue };
            let same_set = engines.iter().find(|e| e.0.eq_ignore_ascii_case(set));
            if let Some((_, f)) = same_set.or_else(|| engines.first().filter(|_| all_alike)) {
                (d.1, d.2, d.3) = (f.zip_path.clone(), f.sha256.clone(), f.size);
            }
        }
        for w in dests.windows(2) {
            if w[0].0.eq_ignore_ascii_case(&w[1].0) {
                return Err(Error::Plan(format!("the release would put two files at {}", w[0].0)));
            }
        }

        let mut backups = Vec::new();
        let mut adds = Vec::new();
        let mut existing = Vec::new();
        let mut kept: Vec<&str> = Vec::new();
        let mut kept_nvfp4 = 0;
        let mut stamp: Option<String> = None;
        for (dest, source, sha, size) in &dests {
            let target = paths::join(&game_dir, dest);
            match fs::symlink_metadata(&target) {
                Ok(m) if m.is_file() && !paths::is_reparse(&m) => {
                    let (sha_old, crc, _) = hash_file(&target)?;
                    let choice = match choices.get(dest) {
                        Some(c) => *c,
                        None if use_defaults && hand_added_set(&game_dir, dest, &dests) => Choice::Keep,
                        None if use_defaults => Choice::default_for(dest),
                        None => Choice::Replace,
                    };
                    existing.push(Existing { path: dest.clone(), choice, sha256: sha_old.clone(), is_proxy: dest.eq_ignore_ascii_case(proxy) });
                    if choice == Choice::Keep {
                        kept_nvfp4 += usize::from(source.starts_with(NVFP4_SOURCE) && !crate::nvfp4::is_text(dest));
                        kept.push(dest);
                        continue;
                    }
                    if stamp.is_none() {
                        stamp = Some(free_stamp(&game_dir)?);
                    }
                    let backup_path = format!("{}/{}/{}", BACKUP_DIR, stamp.as_deref().unwrap_or_default(), dest);
                    backups.push(Entry::Backup { path: dest.clone(), backup_path, crc32: crc, sha256: sha_old });
                }
                Ok(_) => {
                    return Err(Error::Plan(format!(
                        "{} exists and is a folder or link, not a file; OptiScaler-F5 will not replace it",
                        dest
                    )))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::io("look at", &target, e)),
            }
            adds.push(Entry::Add { path: dest.clone(), sha256: sha.clone(), size: *size, source: source.clone() });
        }

        if kept_nvfp4 > 0 {
            warnings.push(format!("You keep other versions of {} of wilsjo2's nvfp4 files. The kernel sets that need them may not work.", kept_nvfp4));
        }

        // Ini edits: computed on the staged bytes so the resulting hash is known before anything runs.
        let mut ini_entries = Vec::new();
        // A kept (existing) OptiScaler.ini is the player's: nothing of ours is written to it.
        if !ini_settings.is_empty() && !kept.contains(&"OptiScaler.ini") {
            let ini_dest = "OptiScaler.ini";
            let Some((_, source, _, _)) = dests.iter().find(|d| d.0 == ini_dest) else {
                return Err(Error::Plan("ini settings were asked for but the package has no OptiScaler.ini to put them in".into()));
            };
            let mut bytes = fs::read(staged.path_of(source)).map_err(|e| Error::io("read staged ini", &staged.path_of(source), e))?;
            for s in ini_settings {
                let before = sha256_bytes(&bytes);
                bytes = ini::set_value(&bytes, &s.section, &s.key, &s.value)?;
                ini_entries.push(Entry::IniSet {
                    path: ini_dest.to_string(),
                    section: s.section.clone(),
                    key: s.key.clone(),
                    value: s.value.clone(),
                    before_sha256: before,
                    after_sha256: sha256_bytes(&bytes),
                });
            }
        }
        if !dests.iter().any(|d| d.0 == proxy) {
            return Err(Error::Plan("the release zip has no OptiScaler.dll".into()));
        }

        let mut entries = backups;
        entries.extend(adds);
        entries.extend(ini_entries);
        for e in &entries {
            e.check(proxy, &exe_name)?;
        }
        // a pack none of whose files goes in (a linked folder, all kept) is not in the game
        let packs = staged
            .packs
            .iter()
            .filter(|p| {
                let prefix = format!("{}{}/", PACK_SOURCE, p.id);
                p.kind == Kind::Builtin || entries.iter().any(|e| matches!(e, Entry::Add { source, .. } if source.starts_with(&prefix)))
            })
            .map(|p| InstalledPack { id: p.id.clone(), name: p.name.clone(), kind: p.kind, sha256: p.sha256.clone() })
            .collect();
        Ok(Plan {
            packs,
            game_dir,
            exe: exe_name,
            proxy_name: proxy.to_string(),
            release: release.to_string(),
            release_sha256: None,
            existing,
            entries,
            not_installed,
            left_out,
            warnings,
        })
    }
}

/// Is `dest` the set list of a kernel set the player added to by hand? Then ours could take their additions off the
/// list: the set's folder holds something nothing in this plan brings, and no pack brings the set.
pub(crate) fn hand_added_set(game_dir: &Path, dest: &str, dests: &[(String, String, String, u64)]) -> bool {
    let parts: Vec<&str> = dest.split('/').collect();
    let [a, b, set, file] = parts[..] else { return false };
    if !(a.eq_ignore_ascii_case("OptiScaler") && b.eq_ignore_ascii_case("nr_kernels") && file.eq_ignore_ascii_case("set.txt")) {
        return false;
    }
    let dir = format!("OptiScaler/nr_kernels/{}", set);
    let prefix = format!("{}/", dir).to_ascii_lowercase();
    !dests.iter().any(|d| d.1.starts_with(PACK_SOURCE) && d.0.to_ascii_lowercase().starts_with(&prefix)) && holds_more(game_dir, &dir, dests)
}

/// Is there a file or folder below `rel` that nothing in the plan brings? Our own leftovers do not count.
fn holds_more(game_dir: &Path, rel: &str, dests: &[(String, String, String, u64)]) -> bool {
    fs::read_dir(paths::join(game_dir, rel)).into_iter().flatten().flatten().any(|e| {
        let name = e.file_name().to_string_lossy().to_string();
        if name.ends_with(".f5part") || name.contains(".f5kept") || name.contains(".f5bak_") {
            return false;
        }
        let child = format!("{}/{}", rel, name);
        let lower = child.to_ascii_lowercase();
        if fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir() && !paths::is_reparse(&m)) {
            let below = format!("{}/", lower);
            !dests.iter().any(|d| d.0.to_ascii_lowercase().starts_with(&below)) || holds_more(game_dir, &child, dests)
        } else {
            !dests.iter().any(|d| d.0.to_ascii_lowercase() == lower)
        }
    })
}

/// `<set>` of `OptiScaler/nr_kernels/<set>/nr_engine.dll`.
pub(crate) fn engine_set(path: &str) -> Option<&str> {
    let mut p = path.split('/');
    let (a, b, set, file) = (p.next()?, p.next()?, p.next()?, p.next()?);
    let is = a.eq_ignore_ascii_case("OptiScaler") && b.eq_ignore_ascii_case("nr_kernels") && file.eq_ignore_ascii_case("nr_engine.dll");
    (is && p.next().is_none()).then_some(set)
}

/// `canonicalize` on Windows returns `\\?\C:\...`; keep paths in the form the player knows.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if !rest.starts_with("UNC\\") {
            return PathBuf::from(rest.to_string());
        }
    }
    p
}

/// `OptiScaler-F5 Backup/<YYYY-MM-DD_HHMMSS>` (the player's local time; the log stays UTC) that does not exist
/// yet; `_2`, `_3` ... if taken. Refuses a backup folder that is a link or a file.
pub(crate) fn free_stamp(game_dir: &Path) -> Result<String> {
    free_stamp_at(game_dir, local_now())
}

fn free_stamp_at(game_dir: &Path, now: (i64, u32, u32, u32, u32, u32)) -> Result<String> {
    let root = game_dir.join(BACKUP_DIR);
    match fs::symlink_metadata(&root) {
        Ok(m) if paths::is_reparse(&m) || !m.is_dir() => {
            return Err(Error::Plan(format!("\"{}\" in the game folder is a link or a file; move it away first", BACKUP_DIR)))
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io("look at", &root, e)),
    }
    let base = stamp_name(now);
    let mut stamp = base.clone();
    for n in 2..1000 {
        if fs::symlink_metadata(root.join(&stamp)).is_err() {
            return Ok(stamp);
        }
        stamp = format!("{}_{}", base, n);
    }
    Err(Error::Plan("could not find a free backup folder name".into()))
}

#[cfg(test)]
mod stamp_tests {
    use super::*;
    #[test]
    fn stamp_uses_the_given_time_and_avoids_taken_names() {
        let t = (2026, 12, 9, 7, 5, 3);
        assert_eq!(stamp_name(t), "2026-12-09_070503");
        assert!(crate::manifest::backup_stamp_ok(&stamp_name(t)));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(free_stamp_at(dir.path(), t).unwrap(), "2026-12-09_070503");
        fs::create_dir_all(dir.path().join(BACKUP_DIR).join("2026-12-09_070503")).unwrap();
        assert_eq!(free_stamp_at(dir.path(), t).unwrap(), "2026-12-09_070503_2");
        fs::create_dir_all(dir.path().join(BACKUP_DIR).join("2026-12-09_070503_2")).unwrap();
        assert_eq!(free_stamp_at(dir.path(), t).unwrap(), "2026-12-09_070503_3");
    }
}
