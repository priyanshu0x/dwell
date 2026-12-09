//! The fingerprint a user's approval is tied to: SHA-256 over every file in
//! the widget folder (path and contents), so editing, adding or removing any
//! file revokes the approval. Links are refused rather than followed, or a
//! script could be swapped behind an unchanged link.

use std::path::{Path, PathBuf};

pub const MAX_FILES: usize = 400;
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// `skip` is the file source's data file, which may change all day without
/// being code.
pub fn of_folder(dir: &Path, skip: Option<&Path>) -> Result<String, String> {
    let mut files = Vec::new();
    collect(dir, dir, &mut files)?;
    let skip = skip.and_then(|path| std::fs::canonicalize(path).ok());
    files.sort();
    let mut hasher = Sha256::new()?;
    let mut total = 0u64;
    for relative in &files {
        let full = dir.join(relative);
        if skip.as_ref().is_some_and(|skip| std::fs::canonicalize(&full).ok().as_ref() == Some(skip)) {
            continue;
        }
        let bytes = std::fs::read(&full).map_err(|error| format!("couldn't read {}: {error}", relative.display()))?;
        total += bytes.len() as u64;
        if total > MAX_BYTES {
            return Err(format!("the folder holds more than {} MB; keep only the widget's own files in it", MAX_BYTES / 1024 / 1024));
        }
        // Normalised separators so the same folder fingerprints alike
        // wherever it was copied from.
        let name = relative.to_string_lossy().replace('\\', "/");
        hasher.update(name.as_bytes())?;
        hasher.update(&[0])?;
        hasher.update(&(bytes.len() as u64).to_le_bytes())?;
        hasher.update(&bytes)?;
    }
    Ok(hasher.finish()?)
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|error| format!("couldn't list {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("couldn't list {}: {error}", dir.display()))?;
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        // A git checkout of a single widget: its history isn't the widget.
        if dir == root && entry.file_name() == ".git" {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path).map_err(|error| format!("couldn't read {}: {error}", relative.display()))?;
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            return Err(format!("{} is a link; copy the real file or folder in instead", relative.display()));
        }
        if meta.is_dir() {
            collect(root, &path, out)?;
        } else if meta.is_file() {
            out.push(relative);
            if out.len() > MAX_FILES {
                return Err(format!("the folder holds more than {MAX_FILES} files; keep only the widget's own files in it"));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(windows)]
mod sha {
    /// SHA-256 from Windows' CNG, so no hashing crate is needed.
    pub struct Sha256 {
        handle: windows_sys::Win32::Security::Cryptography::BCRYPT_HASH_HANDLE,
    }

    impl Sha256 {
        pub fn new() -> Result<Sha256, String> {
            use windows_sys::Win32::Security::Cryptography::{BCryptCreateHash, BCRYPT_SHA256_ALG_HANDLE};
            let mut handle = std::ptr::null_mut();
            let status = unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut handle, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0) };
            if status < 0 {
                return Err(format!("SHA-256 is unavailable (0x{status:08x})"));
            }
            Ok(Sha256 { handle })
        }

        pub fn update(&mut self, bytes: &[u8]) -> Result<(), String> {
            use windows_sys::Win32::Security::Cryptography::BCryptHashData;
            for chunk in bytes.chunks(u32::MAX as usize) {
                let status = unsafe { BCryptHashData(self.handle, chunk.as_ptr(), chunk.len() as u32, 0) };
                if status < 0 {
                    return Err(format!("hashing failed (0x{status:08x})"));
                }
            }
            Ok(())
        }

        pub fn finish(self) -> Result<String, String> {
            use windows_sys::Win32::Security::Cryptography::BCryptFinishHash;
            let mut digest = [0u8; 32];
            let status = unsafe { BCryptFinishHash(self.handle, digest.as_mut_ptr(), 32, 0) };
            if status < 0 {
                return Err(format!("hashing failed (0x{status:08x})"));
            }
            Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
        }
    }

    impl Drop for Sha256 {
        fn drop(&mut self) {
            unsafe {
                windows_sys::Win32::Security::Cryptography::BCryptDestroyHash(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
mod sha {
    use sha2::Digest;

    /// The same three calls as the Windows side, on the `sha2` crate.
    pub struct Sha256(sha2::Sha256);

    impl Sha256 {
        pub fn new() -> Result<Sha256, String> {
            Ok(Sha256(sha2::Sha256::new()))
        }

        pub fn update(&mut self, bytes: &[u8]) -> Result<(), String> {
            self.0.update(bytes);
            Ok(())
        }

        pub fn finish(self) -> Result<String, String> {
            Ok(self.0.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
        }
    }
}

pub use sha::Sha256;

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwell-fp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        dir
    }

    #[test]
    fn sha256_matches_the_standard_vector() {
        let mut hasher = Sha256::new().unwrap();
        hasher.update(b"abc").unwrap();
        assert_eq!(hasher.finish().unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn any_edit_addition_or_removal_changes_it() {
        let dir = temp("edit");
        std::fs::write(dir.join("widget.json"), "{}").unwrap();
        std::fs::write(dir.join("lib").join("a.ps1"), "1").unwrap();
        let first = of_folder(&dir, None).unwrap();
        assert_eq!(first, of_folder(&dir, None).unwrap());
        std::fs::write(dir.join("lib").join("a.ps1"), "2").unwrap();
        let edited = of_folder(&dir, None).unwrap();
        assert_ne!(first, edited);
        std::fs::write(dir.join("extra.txt"), "").unwrap();
        let added = of_folder(&dir, None).unwrap();
        assert_ne!(edited, added);
        std::fs::remove_file(dir.join("extra.txt")).unwrap();
        assert_eq!(edited, of_folder(&dir, None).unwrap());
        // Moving content between files is a change too.
        std::fs::write(dir.join("widget.json"), "{}2").unwrap();
        std::fs::write(dir.join("lib").join("a.ps1"), "").unwrap();
        assert_ne!(edited, of_folder(&dir, None).unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_data_file_and_git_history_are_left_out() {
        let dir = temp("skip");
        std::fs::write(dir.join("widget.json"), "{}").unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let before = of_folder(&dir, Some(&dir.join("data.json"))).unwrap();
        std::fs::write(dir.join("data.json"), "[1]").unwrap();
        std::fs::write(dir.join(".git").join("HEAD"), "x").unwrap();
        assert_eq!(before, of_folder(&dir, Some(&dir.join("data.json"))).unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }
}
