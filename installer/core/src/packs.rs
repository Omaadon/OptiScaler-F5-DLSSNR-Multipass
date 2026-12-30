//! Optional packs (more kernel sets, model weights). A release on GitHub may have `Optional-Packs.json` beside its
//! `Optional-*.zip` files. The list says what each pack is and which cards it is for; the size, SHA-256 and address
//! of a zip come from GitHub's own answer (see `fetch`), never from the list. The list is not trusted.
use crate::error::{Error, Result};
use crate::fetch::{self, Channel};
use crate::log::AppDirs;
use crate::manifest::{Entry, InstalledPack, Manifest};
use crate::mapping::{self, map_pack};
use crate::nvfp4;
use crate::package::{Package, StagedPack, StagedPackage};
use crate::plan::engine_set;
use crate::{paths, sets};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const LIST: &str = "Optional-Packs.json";
pub const MAX_LIST: u64 = 1 << 20;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Kernels,
    Weights,
    /// Its files are in the release zip already.
    Builtin,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Pack {
    /// `[a-z0-9-]`, unique.
    pub id: String,
    pub kind: Kind,
    /// For kernel sets also the folder name under OptiScaler/nr_kernels.
    pub name: String,
    pub about: String,
    /// RTX generations it runs on; empty = every GeForce RTX card.
    pub series: Vec<u32>,
    pub zip: Option<String>,
    pub unpacked: u64,
    /// Files of wilsjo2's it needs: path below OptiScaler/nvfp4, size, CRC32.
    #[serde(default)]
    pub nvfp4: Vec<(String, u64, String)>,
}

/// Read the list. An unknown format or a bad entry means no list at all; an entry of a kind this setup does not know
/// is left out.
pub fn parse(data: &[u8]) -> Result<Vec<Pack>> {
    let bad = || Error::Plan("The list of extras cannot be used.".into());
    if data.len() as u64 > MAX_LIST {
        return Err(bad());
    }
    let v: serde_json::Value = serde_json::from_slice(data).map_err(|_| bad())?;
    if v.get("format").and_then(|f| f.as_u64()) != Some(1) {
        return Err(bad());
    }
    let all = v.get("packs").and_then(|p| p.as_array()).filter(|a| a.len() <= 64).ok_or_else(bad)?;
    let (mut ids, mut zips, mut sets) = (HashSet::new(), HashSet::new(), HashSet::new());
    let mut out = Vec::new();
    let mut files: HashMap<String, (u64, String)> = HashMap::new(); // one nvfp4 path is one file, whoever names it
    for e in all {
        if !matches!(e.get("kind").and_then(|k| k.as_str()), Some("kernels" | "weights" | "builtin")) {
            continue;
        }
        let mut p = Pack::deserialize(e).map_err(|_| bad())?;
        let plain = |s: &str| s.len() <= 64 && paths::check_file_name(s).is_ok_and(|n| n == s);
        let id_ok = plain(&p.id) && p.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let text_ok = plain(&p.name) && p.about.len() <= 300 && !p.about.chars().any(char::is_control);
        let nvfp4_ok = p.nvfp4.len() <= 4096
            && p.nvfp4.iter_mut().all(|(path, size, crc)| {
                let Ok(plain_path) = paths::check_rel(path) else { return false };
                *path = plain_path;
                let file = (*size, crc.to_ascii_uppercase());
                !mapping::is_program(path)
                    && crc.len() == 8
                    && crc.bytes().all(|b| b.is_ascii_hexdigit())
                    && *files.entry(path.to_ascii_lowercase()).or_insert_with(|| file.clone()) == file
            });
        if !id_ok || !text_ok || !nvfp4_ok || p.series.len() > 8 || !ids.insert(p.id.clone()) {
            return Err(bad());
        }
        if p.kind != Kind::Builtin {
            let zip = p.zip.as_deref().filter(|z| {
                let l = z.to_ascii_lowercase();
                paths::check_file_name(z).is_ok_and(|n| n == *z) && z.starts_with("Optional-") && l.ends_with(".zip")
            });
            if !zip.is_some_and(|z| zips.insert(z.to_ascii_lowercase())) {
                return Err(bad());
            }
        }
        if p.kind == Kind::Kernels && !sets.insert(p.name.to_lowercase()) {
            return Err(bad());
        }
        out.push(p);
    }
    Ok(out)
}

/// Why this PC's card cannot use a pack made for `series`, or None if it can.
pub fn unsuited(series: &[u32], card: Option<u32>) -> Option<String> {
    let Some(card) = card else { return Some("Needs a GeForce RTX card. None was found.".into()) };
    if series.is_empty() || series.contains(&card) {
        return None;
    }
    let mut names: Vec<String> = series.iter().map(|s| s.to_string()).collect();
    let last = names.pop().unwrap_or_default();
    let list = if names.is_empty() { last } else { format!("{} and {}", names.join(", "), last) };
    Some(format!("For RTX {} cards. Yours is RTX {}.", list, card))
}

/// A pack of a release that can be downloaded: the list's entry joined with its zip on the release page.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PackOffer {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub about: String,
    pub unpacked: u64,
    pub zip: String,
    pub size: u64,
    pub sha256: String,
    pub url: String,
    #[serde(skip)]
    pub nvfp4: Vec<nvfp4::Need>,
    /// Why it cannot be ticked on this PC.
    pub blocked: Option<String>,
    /// On this PC already, whole.
    pub downloaded: bool,
}

/// Why a pack cannot be ticked for this game: the card, or a folder it would write to is a link. The one place that
/// decides.
pub fn why_not(p: &PackOffer, game_dir: Option<&Path>) -> Option<String> {
    p.blocked.clone().or_else(|| {
        let game = game_dir?;
        let said = |link: String| format!("\"{}\" in this game's folder is a link, and files are never written through it.", link);
        let own = match p.kind {
            Kind::Kernels => Some(format!("OptiScaler/nr_kernels/{}/x", p.name)),
            Kind::Weights => Some("OptiScaler/nr_weights/x".to_string()),
            Kind::Builtin => None,
        };
        if let Some(link) = own.and_then(|below| paths::reparse_ancestor(game, &below)) {
            return Some(said(link));
        }
        // a linked nvfp4 folder that has every file already is no problem
        let link = paths::reparse_ancestor(game, "OptiScaler/nvfp4/x")?;
        (!nvfp4::missing(Some(game), std::slice::from_ref(p)).is_empty()).then(|| said(link))
    })
}

/// What the page shows for a pack with this game chosen.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PackState {
    pub id: String,
    pub blocked: Option<String>,
    pub downloaded: bool,
}

pub fn states(app: &AppDirs, channel: Channel, packs: &[PackOffer], game_dir: Option<&Path>) -> Vec<PackState> {
    packs.iter().map(|p| PackState { id: p.id.clone(), blocked: why_not(p, game_dir), downloaded: fetch::have_pack(app, channel, p) }).collect()
}

/// The packs and, for the ticked ones, wilsjo2's files.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub packs: Vec<PackState>,
    pub nvfp4: Option<nvfp4::State>,
}

pub fn status(app: &AppDirs, src: &nvfp4::Source, channel: Channel, packs: &[PackOffer], game_dir: Option<&Path>, ticked: &[String]) -> Status {
    let states = states(app, channel, packs, game_dir);
    let picked: Vec<PackOffer> =
        packs.iter().zip(&states).filter(|(p, s)| s.blocked.is_none() && ticked.contains(&p.id)).map(|(p, _)| p.clone()).collect();
    Status { packs: states, nvfp4: nvfp4::state(app, src, &picked, game_dir) }
}

/// The packs in a game. A record from before they were listed says it through its files: a kernels pack is in if its
/// set.txt came from it, a weights pack if any of its files did, and a set of the release's own (`offered`) if all of
/// wilsjo2's files it needs are there.
pub fn in_game(m: &Manifest, game_dir: &Path, offered: &[PackOffer]) -> Vec<InstalledPack> {
    if let Some(list) = &m.packs {
        return list.clone();
    }
    let mut out: Vec<InstalledPack> = Vec::new();
    for e in &m.entries {
        let Entry::Add { path, source, .. } = e else { continue };
        let Some((id, _)) = source.strip_prefix(mapping::PACK_SOURCE).and_then(|r| r.split_once('/')) else { continue };
        let parts: Vec<&str> = path.split('/').collect();
        let (kind, name) = match parts[..] {
            [_, folder, set, file] if folder.eq_ignore_ascii_case("nr_kernels") && file.eq_ignore_ascii_case("set.txt") => (Kind::Kernels, set.to_string()),
            [_, folder, ..] if folder.eq_ignore_ascii_case("nr_weights") => {
                (Kind::Weights, offered.iter().find(|p| p.id == id).map_or("Model weights".to_string(), |p| p.name.clone()))
            }
            _ => continue,
        };
        if !out.iter().any(|p| p.id == id) {
            out.push(InstalledPack { id: id.to_string(), name, kind, sha256: String::new() });
        }
    }
    for p in offered.iter().filter(|p| p.kind == Kind::Builtin && !p.nvfp4.is_empty()) {
        if nvfp4::missing(Some(game_dir), std::slice::from_ref(p)).is_empty() {
            out.push(InstalledPack { id: p.id.clone(), name: p.name.clone(), kind: p.kind, sha256: String::new() });
        }
    }
    out
}

/// Is a file of a pack that is in the game gone? Its own recorded files, a set's engine dll, and wilsjo2's files the
/// set's list names. Only whether they are there is looked at: the files are too large to hash for a page.
pub fn lacks_files(m: &Manifest, game_dir: &Path, p: &InstalledPack) -> bool {
    let gone = |rel: &str| std::fs::symlink_metadata(paths::join(game_dir, rel)).is_err();
    let prefix = format!("{}{}/", mapping::PACK_SOURCE, p.id);
    let recorded = m.entries.iter().any(|e| {
        let Entry::Add { path, source, .. } = e else { return false };
        let engine = p.kind == Kind::Kernels && engine_set(path).is_some_and(|s| s.eq_ignore_ascii_case(&p.name));
        (source.starts_with(&prefix) || engine) && gone(path)
    });
    recorded
        || p.kind != Kind::Weights
            && sets::read(game_dir, &p.name).is_some_and(|s| s.from_nvfp4() && s.files.iter().any(|f| gone(&format!("{}/{}", nvfp4::FOLDER, f.0))))
}

/// Put a downloaded pack among the unpacked release files, so the install treats it like any other: listed, recorded,
/// undone. A pack that holds anything it may not bring is refused as a whole.
pub fn add_to_stage(app: &AppDirs, channel: Channel, p: &PackOffer, staged: &mut StagedPackage) -> Result<()> {
    stage_pack(app, channel, p, staged).map_err(|e| Error::Plan(format!("{} Untick {} to go on without it.", e, p.name)))
}

fn stage_pack(app: &AppDirs, channel: Channel, p: &PackOffer, staged: &mut StagedPackage) -> Result<()> {
    if let Some(why) = &p.blocked {
        return Err(Error::Plan(format!("{} cannot be installed. {}", p.name, why)));
    }
    let set = match p.kind {
        Kind::Kernels => Some(p.name.as_str()),
        Kind::Weights => None,
        // its set is among the release files; only nvfp4 files are added, and the record says it is in
        Kind::Builtin => {
            staged.packs.push(StagedPack { id: p.id.clone(), name: p.name.clone(), kind: p.kind, sha256: String::new() });
            return Ok(());
        }
    };
    let zip = fetch::pack_file(app, channel, p)?;
    if !fetch::whole(&zip, p.size, &p.sha256)? {
        let _ = std::fs::remove_file(&zip);
        return Err(Error::Plan(format!("{} is not downloaded, or the download is damaged. Download it again.", p.name)));
    }
    let pkg = Package::open(&zip)?;
    let files = || pkg.entries.iter().filter(|e| !e.is_dir);
    if let Some(e) = files().find(|e| map_pack(set, &e.name).is_none()) {
        return Err(Error::Plan(format!("The pack {} was refused: it holds \"{}\", which it may not bring. Nothing was changed.", p.name, e.name)));
    }
    if files().next().is_none() {
        return Err(Error::Plan(format!("The pack {} is empty.", p.name)));
    }
    let unpacked = pkg.stage(&staged.root.join(mapping::PACK_STAGE).join(&p.id), |_| true)?;
    staged.files.extend(unpacked.files.into_iter().map(|mut f| {
        f.zip_path = format!("{}{}/{}", mapping::PACK_SOURCE, p.id, f.zip_path);
        f
    }));
    staged.packs.push(StagedPack { id: p.id.clone(), name: p.name.clone(), kind: p.kind, sha256: p.sha256.clone() });
    Ok(())
}
