//! Which file of the release zip goes where in the game folder. The one table Stories 2-3 reuse.
//!
//! Release zip layout (v0.1.42), paths relative to the game exe's folder:
//!
//! | In the zip                                 | In the game folder        | Why |
//! |--------------------------------------------|---------------------------|-----|
//! | `OptiScaler.dll`                           | the chosen proxy name     | the game loads it under that name |
//! | `OptiScaler.ini`                           | `OptiScaler.ini`          | settings |
//! | `OptiScaler/**` (dlls, plugins, streamline, LUTs, nr_kernels, ...) | same path | runtime files OptiScaler looks for here |
//! | `nvngx.dll_dlssnr.dll`                     | same                      | Neural Rendering forwarder, loaded by name |
//! | `Licenses/**`, `LICENSE`                   | `OptiScaler/Licenses/**`  | legal notices travel with the files; kept inside our own folder so they cannot mix with a game's own Licenses folder |
//! | `dlssnr-runtime/nvngx_dlssnr.dll` (not in the zip: the version the player picked, see `runtime`) | `nvngx_dlssnr.dll` | NVIDIA's Neural Rendering file |
//! | from an optional kernels pack (see `packs`): `OptiScaler/nr_kernels/<its set>/**` | same path | |
//! | from an optional weights pack: `nr_weights/**` | `OptiScaler/nr_weights/**` | where OptiScaler looks for them |
//! | everything else (`docs/`, `*.md`, `setup_windows.bat`, `setup_linux.sh`, `get_*.ps1`, `SHA256SUMS.txt`, `redist/`, the "EXTRACT ALL FILES" marker) | not installed | documentation, the old scripts this app replaces, and manifests only those scripts read |
//!
//! Existing files that would be overwritten are moved to `OptiScaler-F5 Backup/<stamp>/` (see `plan`), or kept, per the player.
//!
//! Folder entries are never installed (a folder appears when a file needs it, and we record that).
use crate::error::{Error, Result};

/// Names OptiScaler can run under (the game loads one of these from its own folder).
pub const PROXY_NAMES: [&str; 8] = [
    "dxgi.dll",
    "winmm.dll",
    "version.dll",
    "d3d12.dll",
    "dbghelp.dll",
    "wininet.dll",
    "winhttp.dll",
    "OptiScaler.asi",
];
// TODO(Story 2): OptiScaler.asi is only usable when the game has an ASI loader, and a game that already has a manual
// OptiScaler install should be detected; both come from the scanner. Story 1 lets the player pick any name.
pub const DEFAULT_PROXY: &str = "dxgi.dll";

/// Where the downloaded Neural Rendering file is put among the unpacked release files.
pub const RUNTIME_SOURCE: &str = "dlssnr-runtime/nvngx_dlssnr.dll";

#[derive(Debug, PartialEq, Eq)]
pub enum Mapped {
    /// Install at this relative path.
    Install(String),
    /// Leave it out; the text says why (shown in the package summary).
    Skip(&'static str),
}

/// How a file of an optional pack is named among the staged files and in the install record: `pack:<id>/<path>`. A
/// release entry can never start like this (`:` is refused).
pub const PACK_SOURCE: &str = "pack:";
/// Where the packs are unpacked, below the staging folder.
pub const PACK_STAGE: &str = "extras-unpacked";

/// How a file of wilsjo2's nvfp4 folder is named among the staged files: `nvfp4:<path in the game>`.
pub const NVFP4_SOURCE: &str = "nvfp4:";
pub const NVFP4_STAGE: &str = "nvfp4-unpacked";

/// A program or script: nothing a pack or a set may bring (but see `map_pack`).
pub fn is_program(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".exe", ".dll", ".asi", ".sys", ".com", ".scr", ".msi", ".bat", ".cmd", ".ps1", ".vbs"].iter().any(|e| lower.ends_with(e))
}

/// Where a file of an optional pack goes, or None if the pack may not bring it. A kernels pack (`kernel_set` = its
/// name) writes only into its own set's folder, a weights pack only brings `nr_weights/**`. Neither brings a program,
/// apart from the engine dll at the top of a kernel set.
pub fn map_pack(kernel_set: Option<&str>, path: &str) -> Option<String> {
    let (from, to) = match kernel_set {
        Some(set) => {
            let dir = format!("OptiScaler/nr_kernels/{}/", set);
            (dir.clone(), dir)
        }
        None => ("nr_weights/".to_string(), "OptiScaler/nr_weights/".to_string()),
    };
    let rest = path.get(from.len()..).filter(|r| !r.is_empty())?;
    if !path[..from.len()].eq_ignore_ascii_case(&from) {
        return None;
    }
    if is_program(rest) && !(kernel_set.is_some() && rest.eq_ignore_ascii_case("nr_engine.dll")) {
        return None;
    }
    Some(format!("{}{}", to, rest))
}

pub fn check_proxy(name: &str) -> Result<&'static str> {
    PROXY_NAMES
        .iter()
        .find(|p| p.eq_ignore_ascii_case(name))
        .copied()
        .ok_or_else(|| Error::Plan(format!("\"{}\" is not a name OptiScaler can run under", name)))
}

/// `zip_path` is the entry name already checked by `paths::check_rel` (`/` separators).
pub fn map_entry(zip_path: &str, proxy: &str) -> Mapped {
    if is_setup_exe(zip_path) {
        return Mapped::Skip("this setup program itself; it is not part of the game install");
    }
    if zip_path.eq_ignore_ascii_case("OptiScaler.dll") {
        return Mapped::Install(proxy.to_string());
    }
    if zip_path.eq_ignore_ascii_case("OptiScaler.ini") || zip_path.eq_ignore_ascii_case("nvngx.dll_dlssnr.dll") {
        return Mapped::Install(zip_path.to_string());
    }
    if zip_path.len() > 11 && zip_path.get(..11).map_or(false, |h| h.eq_ignore_ascii_case("OptiScaler/")) {
        return Mapped::Install(zip_path.to_string());
    }
    if zip_path == RUNTIME_SOURCE {
        return Mapped::Install(crate::runtime::FILE.to_string());
    }
    let lower = zip_path.to_ascii_lowercase();
    if lower.starts_with("licenses/") && lower.len() > 9 {
        return Mapped::Install(format!("OptiScaler/Licenses/{}", &zip_path[9..]));
    }
    if zip_path == "LICENSE" {
        return Mapped::Install("OptiScaler/Licenses/LICENSE".to_string());
    }
    if lower.starts_with("docs/") {
        Mapped::Skip("documentation")
    } else if lower.starts_with("redist/") {
        Mapped::Skip("manifests used only by the old get_*.ps1 scripts")
    } else if lower.ends_with(".md") || lower == "sha256sums.txt" {
        Mapped::Skip("documentation")
    } else if lower.ends_with(".bat") || lower.ends_with(".sh") || lower.ends_with(".ps1") {
        Mapped::Skip("old setup scripts, replaced by this app")
    } else {
        Mapped::Skip("not part of the game install")
    }
}

/// The setup exe ships in the release zip; it (also "OptiScaler-F5 Setup.exe" or a renamed copy such as "OptiScaler-F5-Setup (1).exe") must never
/// be copied into a game. Only files at the release root count.
pub fn is_setup_exe(zip_path: &str) -> bool {
    let l = zip_path.to_ascii_lowercase();
    !l.contains('/') && l.starts_with("optiscaler-f5") && l.contains("setup") && l.ends_with(".exe")
}

/// True if `path` is somewhere `map_entry` could have put a file (used to distrust manifests).
pub fn is_install_path(path: &str, proxy: &str) -> bool {
    let p = path.to_ascii_lowercase();
    PROXY_NAMES.iter().any(|n| n.eq_ignore_ascii_case(proxy))
        && (p == proxy.to_ascii_lowercase()
            || p == "optiscaler.ini"
            || p == "nvngx.dll_dlssnr.dll"
            || p == crate::runtime::FILE
            || p.starts_with("optiscaler/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table() {
        assert_eq!(map_entry("OptiScaler.dll", "winmm.dll"), Mapped::Install("winmm.dll".into()));
        assert_eq!(map_entry("OptiScaler.ini", "x"), Mapped::Install("OptiScaler.ini".into()));
        assert_eq!(map_entry("OptiScaler/plugins/f5low.dll", "x"), Mapped::Install("OptiScaler/plugins/f5low.dll".into()));
        assert_eq!(map_entry("nvngx.dll_dlssnr.dll", "x"), Mapped::Install("nvngx.dll_dlssnr.dll".into()));
        assert_eq!(map_entry("Licenses/x.txt", "x"), Mapped::Install("OptiScaler/Licenses/x.txt".into()));
        assert_eq!(map_entry("LICENSE", "x"), Mapped::Install("OptiScaler/Licenses/LICENSE".into()));
        for s in ["OptiScaler-F5-Setup.exe", "optiscaler-f5-setup (1).EXE", "OptiScaler-F5 Setup.exe"] {
            assert!(matches!(map_entry(s, "dxgi.dll"), Mapped::Skip(_)), "{}", s);
        }
        for s in ["docs/a.md", "README.md", "setup_windows.bat", "redist/fsr4/manifest.json", "SHA256SUMS.txt", "!! EXTRACT ALL FILES TO GAME FOLDER !!"] {
            assert!(matches!(map_entry(s, "dxgi.dll"), Mapped::Skip(_)), "{}", s);
        }
    }
}
