//! Keep an unrelated entry in the real cleanup fixture on every Unix host.
//! Opaque-byte rejection is also exercised against the actual ownership parser
//! by tools/test-native-temp-names.py, even on filesystems that reject the name.
use std::{ffi::OsStr, io::{self, Write}, os::unix::ffi::OsStrExt, path::{Path, PathBuf}};

pub struct Entry {
    pub path: PathBuf,
    pub opaque_name_on_disk: bool,
}

fn put(path: &Path) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(b"unrelated")
}

pub fn create(directory: &Path) -> io::Result<Entry> {
    let path = directory.join(OsStr::from_bytes(b"lust-4000000002\xff"));
    match put(&path) {
        Ok(()) => Ok(Entry { path, opaque_name_on_disk: true }),
        // Darwin's EILSEQ means the filesystem cannot represent this name.
        // Keep the real preservation control with a representable, unowned
        // name; do not swallow permission, space, or preexisting-file errors.
        Err(error) if cfg!(target_os = "macos") && error.raw_os_error() == Some(92) => {
            let path = directory.join("lust-4000000002-unowned");
            put(&path)?;
            Ok(Entry { path, opaque_name_on_disk: false })
        }
        Err(error) => Err(error),
    }
}
