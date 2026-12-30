//! wilsjo2's nvfp4 files: what some kernel sets need and no pack may bring. They come once from our copy of his
//! release (or from a zip the player has), and only the files the ticked sets name go into a game.
use crate::error::{Error, Result};
use crate::fetch;
use crate::hashing::{hash_file, sha256_bytes};
use crate::log::AppDirs;
use crate::mapping::{NVFP4_SOURCE, NVFP4_STAGE};
use crate::package::{Package, StagedFile, StagedPackage};
use crate::packs::PackOffer;
use crate::{paths, space};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// Where the files go in a game, and where both zips have them.
pub(crate) const FOLDER: &str = "OptiScaler/nvfp4";
/// His licence and the note on where the files are from: installed whenever anything of his is.
const TEXTS: [(&str, &[u8]); 2] =
    [("LICENSE.txt", include_bytes!("../../rules/nvfp4-LICENSE.txt")), ("README-backup.txt", include_bytes!("../../rules/nvfp4-README.txt"))];

#[derive(Deserialize, Clone, Debug)]
pub struct Zip {
    pub zip: String,
    pub size: u64,
    pub sha256: String,
}

/// Our copy (with its address), and wilsjo2's own release zip, which is accepted from the player's PC only.
#[derive(Deserialize, Clone, Debug)]
pub struct Source {
    pub url: String,
    #[serde(flatten)]
    pub ours: Zip,
    pub original: Zip,
}

pub fn source() -> &'static Source {
    static SOURCE: OnceLock<Source> = OnceLock::new();
    SOURCE.get_or_init(|| serde_json::from_str(include_str!("../../rules/nvfp4.json")).expect("rules/nvfp4.json"))
}

/// Path below the nvfp4 folder, size, CRC32.
pub type Need = (String, u64, String);

/// Every file the picked sets need, each once.
pub fn needed(picked: &[PackOffer]) -> Vec<Need> {
    let mut seen: HashSet<String> = TEXTS.iter().map(|t| t.0.to_ascii_lowercase()).collect();
    picked.iter().flat_map(|p| &p.nvfp4).filter(|f| seen.insert(f.0.to_ascii_lowercase())).cloned().collect()
}

/// Is this one of his two texts, at its place in a game?
pub fn is_text(dest: &str) -> bool {
    TEXTS.iter().any(|t| dest.eq_ignore_ascii_case(&format!("{}/{}", FOLDER, t.0)))
}

/// The file's CRC32. The page asks on every tick and the files are over 1 GB, so what was read is remembered while the
/// size and write time stay; `fresh` reads it in any case.
fn crc_of(at: &Path, size: u64, fresh: bool) -> Option<String> {
    static SEEN: Mutex<BTreeMap<PathBuf, (u64, SystemTime, String)>> = Mutex::new(BTreeMap::new());
    let m = fs::metadata(at).ok().filter(|m| m.is_file() && m.len() == size)?;
    let written = m.modified().ok();
    if !fresh {
        if let Some((s, w, crc)) = SEEN.lock().unwrap_or_else(|e| e.into_inner()).get(at) {
            if *s == size && Some(*w) == written {
                return Some(crc.clone());
            }
        }
    }
    let crc = hash_file(at).ok()?.1;
    if let Some(w) = written {
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).insert(at.to_path_buf(), (size, w, crc.clone()));
    }
    Some(crc)
}

/// The files the game does not have yet with this content, the two texts among them if anything else is.
pub fn missing(game_dir: Option<&Path>, picked: &[PackOffer]) -> Vec<Need> {
    lacking(game_dir, picked, false)
}

fn lacking(game_dir: Option<&Path>, picked: &[PackOffer], fresh: bool) -> Vec<Need> {
    let there = |f: &Need| {
        game_dir.is_some_and(|game| {
            let at = paths::join(game, &format!("{}/{}", FOLDER, f.0));
            crc_of(&at, f.1, fresh).is_some_and(|crc| crc.eq_ignore_ascii_case(&f.2))
        })
    };
    let mut out: Vec<Need> = needed(picked).into_iter().filter(|f| !there(f)).collect();
    if !out.is_empty() {
        let texts = TEXTS.iter().map(|(name, data)| (name.to_string(), data.len() as u64, format!("{:08X}", crc32fast::hash(data))));
        out.extend(texts.filter(|f| !there(f)));
    }
    out
}

fn cache(app: &AppDirs, z: &Zip) -> PathBuf {
    app.downloads().join("nvfp4").join(&z.zip)
}

/// The zip on this PC, by size; its hash is checked before it is used.
fn have<'a>(app: &AppDirs, src: &'a Source) -> Option<(PathBuf, &'a Zip)> {
    [&src.ours, &src.original].into_iter().map(|z| (cache(app, z), z)).find(|(p, z)| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == z.size))
}

/// Fetch our copy, going on where an earlier try stopped.
pub fn download(app: &AppDirs, src: &Source, allowed: fn(&str) -> bool, progress: &mut dyn FnMut(u64) -> bool) -> Result<()> {
    fetch::save_resumable(&cache(app, &src.ours), src.ours.size, &src.ours.sha256, &src.url, false, allowed, progress)
}

/// "I have the file": keep a copy of the player's zip, if it is one of the two known ones.
pub fn import(app: &AppDirs, src: &Source, from: &Path) -> Result<()> {
    let other = || Error::Plan(format!("This is not {} or wilsjo2's own {}, or the file is damaged.", src.ours.zip, src.original.zip));
    let dir = app.downloads().join("nvfp4");
    // copies of a setup that was closed half way; one that is still being written cannot be deleted
    for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("import-") && name.ends_with(".part") {
            let _ = fs::remove_file(e.path());
        }
    }
    let size = fs::metadata(from).map_err(|e| Error::io("open", from, e))?.len();
    if size != src.ours.size && size != src.original.size {
        return Err(other());
    }
    let sha256 = hash_file(from)?.0;
    let z = [&src.ours, &src.original].into_iter().find(|z| z.size == size && z.sha256 == sha256).ok_or_else(other)?;
    let to = cache(app, z);
    if fetch::whole(&to, z.size, &z.sha256)? {
        return Ok(());
    }
    space::need(&dir, size)?;
    fs::create_dir_all(&dir).map_err(|e| Error::io("create download folder", &dir, e))?;
    let part = dir.join(format!("import-{}.part", std::process::id()));
    let res = fs::copy(from, &part).map_err(|e| Error::io("copy", from, e)).and_then(|_| {
        if !fetch::whole(&part, z.size, &z.sha256)? {
            return Err(other());
        }
        let _ = fs::remove_file(&to);
        paths::retry(|| fs::rename(&part, &to)).map_err(|e| Error::io("save the file", &to, e))
    });
    let _ = fs::remove_file(&part);
    res
}

/// What the page shows about the files for the ticked sets.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// Bytes still to put into the game; 0 = it has them all.
    pub game: u64,
    pub zip: u64,
    /// The zip is on this PC.
    pub have: bool,
    pub url: String,
}

/// None if no ticked set needs any.
pub fn state(app: &AppDirs, src: &Source, picked: &[PackOffer], game_dir: Option<&Path>) -> Option<State> {
    if needed(picked).is_empty() {
        return None;
    }
    let game = missing(game_dir, picked).iter().map(|f| f.1).sum();
    Some(State { game, zip: src.ours.size, have: have(app, src).is_some(), url: src.url.clone() })
}

/// Unpack what the game is missing, checked file by file, among the release files.
pub fn add_to_stage(app: &AppDirs, src: &Source, picked: &[PackOffer], game_dir: Option<&Path>, staged: &mut StagedPackage) -> Result<()> {
    // read anew: what is left out here is never looked at again
    let files = lacking(game_dir, picked, true);
    if files.is_empty() {
        return Ok(());
    }
    stage(app, src, &files, staged).map_err(|e| {
        let names: Vec<&str> = picked.iter().filter(|p| !p.nvfp4.is_empty()).map(|p| p.name.as_str()).collect();
        Error::Plan(format!("{} Untick {} to go on without it.", e, names.join(" and ")))
    })
}

fn stage(app: &AppDirs, src: &Source, files: &[Need], staged: &mut StagedPackage) -> Result<()> {
    let damaged = || Error::Plan("wilsjo2's nvfp4 files are not downloaded, or the download is damaged. Download the extras again.".into());
    let (zip, z) = have(app, src).ok_or_else(damaged)?;
    if !fetch::whole(&zip, z.size, &z.sha256)? {
        let _ = fs::remove_file(&zip);
        return Err(damaged());
    }
    let text = |f: &Need| TEXTS.iter().find(|t| t.0 == f.0);
    let mut want: HashMap<String, &Need> = files.iter().filter(|f| text(f).is_none()).map(|f| (format!("{}/{}", FOLDER, f.0).to_ascii_lowercase(), f)).collect();
    // his own zip holds a whole OptiScaler: nothing but the named files is ever unpacked
    let root = staged.root.join(NVFP4_STAGE);
    let unpacked = Package::open(&zip)?.stage(&root, |n| want.contains_key(&n.to_ascii_lowercase()))?;
    for u in unpacked.files {
        let Some(f) = want.remove(&u.zip_path.to_ascii_lowercase()) else { continue };
        if u.size != f.1 || !hash_file(&paths::join(&root, &u.zip_path))?.1.eq_ignore_ascii_case(&f.2) {
            return Err(Error::Plan(format!("The zip's {} is not the file the set needs. Nothing was changed.", f.0)));
        }
        staged.files.push(StagedFile { zip_path: format!("{}{}/{}", NVFP4_SOURCE, FOLDER, f.0), sha256: u.sha256, size: u.size });
    }
    if let Some(f) = want.values().next() {
        return Err(Error::Plan(format!("The zip does not hold {}, which the set needs. Nothing was changed.", f.0)));
    }
    for f in files {
        let Some((name, data)) = text(f) else { continue };
        let at = paths::join(&root, &format!("{}/{}", FOLDER, name));
        fs::create_dir_all(paths::join(&root, FOLDER)).and_then(|_| fs::write(&at, data)).map_err(|e| Error::io("write staged file", &at, e))?;
        staged.files.push(StagedFile { zip_path: format!("{}{}/{}", NVFP4_SOURCE, FOLDER, name), sha256: sha256_bytes(data), size: f.1 });
    }
    Ok(())
}
