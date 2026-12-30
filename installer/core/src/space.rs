//! Free space on a drive, asked before a large download and before files are written into a game.
use crate::error::{Error, Result};
use std::path::{Component, Path};

/// Kept free on top of what is needed.
pub const MARGIN: u64 = 64 << 20;

/// Test hook: the free space this thread is told about.
#[doc(hidden)]
pub mod stub {
    use std::cell::Cell;
    thread_local! { pub(super) static FREE: Cell<Option<u64>> = const { Cell::new(None) }; }
    pub fn set(free: Option<u64>) {
        FREE.with(|f| f.set(free));
    }
}

/// Bytes free for this user where `path` is (or would be). None if Windows does not say.
pub fn free(path: &Path) -> Option<u64> {
    stub::FREE.with(|f| f.get()).or_else(|| path.ancestors().find(|p| p.is_dir()).and_then(ask))
}

#[cfg(windows)]
fn ask(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, free_to_caller: *mut u64, total: *mut u64, total_free: *mut u64) -> i32;
    }
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: `wide` ends in a zero; the two outputs not wanted may be null.
    (unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(free)
}

#[cfg(not(windows))]
fn ask(_dir: &Path) -> Option<u64> {
    None
}

/// Fail with a plain sentence unless `bytes` (and a margin) fit where `path` is. A drive that does not say is let
/// through: the write itself still fails safely.
pub fn need(path: &Path, bytes: u64) -> Result<()> {
    let needed = bytes.saturating_add(MARGIN);
    match free(path) {
        Some(free) if free < needed => {
            let drive = match path.components().next() {
                Some(Component::Prefix(p)) => p.as_os_str().to_string_lossy().trim_start_matches(r"\\?\").to_string(),
                _ => path.display().to_string(),
            };
            Err(Error::Plan(format!("Not enough free space on drive {} {} needed, {} free.", drive, size(needed), size(free))))
        }
        _ => Ok(()),
    }
}

fn size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{} MB", bytes.div_ceil(1 << 20))
    }
}
