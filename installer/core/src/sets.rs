//! A kernel set's `set.txt`, as far as the setup needs it: which files it lists and which cards it runs on. The game's
//! own reader is `DlssNr_EngineRules.h` (ParseManifest, GpuRefusal). The file is not trusted.
use crate::paths;
use std::io::Read;
use std::path::Path;

const MAX_LIST: u64 = 1 << 20;
const MAX_FILES: usize = 4096;

#[derive(Debug, Default)]
pub struct SetList {
    /// "nvfp4", "int8" or "fp8"; "" for a set that runs without a plugin of its own.
    pub engine: String,
    /// The plugin's file name in the set's folder.
    pub dll: String,
    /// The folder of the OptiScaler folder that holds the files; None: the set's own folder.
    pub files_from: Option<String>,
    /// `file.` and `packb.` lines (path, size), below `files_from` or the set's folder.
    pub files: Vec<(String, u64)>,
    /// `fileb.` lines, always below the set's folder.
    pub own: Vec<(String, u64)>,
}

impl SetList {
    /// Are its files in wilsjo2's nvfp4 folder?
    pub fn from_nvfp4(&self) -> bool {
        self.files_from.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("nvfp4"))
    }

    /// Can the engine run on this card, by the game's own rule? False for a set without a known engine.
    pub fn runs_on(&self, card: Option<u32>) -> bool {
        let Some(card) = card else { return false };
        let code = |sm: &str| self.files.iter().any(|f| f.0.to_ascii_lowercase().ends_with(sm));
        match self.engine.to_ascii_lowercase().as_str() {
            "nvfp4" => card == 50,
            "int8" | "fp8" => {
                let rtx20 = self.engine.eq_ignore_ascii_case("int8") && code(".sm75.cubin");
                let only20 = rtx20 && ![".sm86.cubin", ".sm89.cubin", ".sm120.cubin"].iter().any(|s| code(s));
                if card == 20 { rtx20 } else { card >= 30 && !only20 }
            }
            _ => false,
        }
    }
}

/// None if anything about the file list cannot be used.
pub fn parse(data: &[u8]) -> Option<SetList> {
    let text = std::str::from_utf8(data).ok()?;
    let mut s = SetList::default();
    for line in text.lines() {
        let line = line.trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let (key, value) = (key.trim(), value.trim());
        match key {
            "engine" => s.engine = value.to_string(),
            "engine_dll" => s.dll = paths::check_file_name(value).ok()?,
            "files_from" => s.files_from = Some(paths::check_file_name(value).ok()?),
            _ if ["file.", "fileb.", "packb."].iter().any(|p| key.starts_with(p)) => {
                let mut parts = value.split('|');
                let path = paths::check_rel(parts.next()?.trim()).ok()?;
                let size = parts.next()?.trim().parse().ok()?;
                parts.next()?; // the CRC32
                let list = if key.starts_with("fileb.") { &mut s.own } else { &mut s.files };
                if list.len() >= MAX_FILES {
                    return None;
                }
                list.push((path, size));
            }
            _ => {}
        }
    }
    Some(s)
}

/// The set.txt of `OptiScaler/nr_kernels/<set>`, if it can be read.
pub fn read(game_dir: &Path, set: &str) -> Option<SetList> {
    let at = paths::join(game_dir, &format!("OptiScaler/nr_kernels/{}/set.txt", paths::check_file_name(set).ok()?));
    let mut data = Vec::new();
    std::fs::File::open(at).ok()?.take(MAX_LIST + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > MAX_LIST {
        return None;
    }
    parse(&data)
}
