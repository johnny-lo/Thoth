use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub struct Stamp {
    len: u64,
    modified: SystemTime,
    hash: String,
}

pub struct ExeWatch {
    path: PathBuf,
    file: File,
    len: u64,
    modified: SystemTime,
    replaced: bool,
}

impl ExeWatch {
    pub fn start(path: PathBuf) -> Option<Self> {
        let file = File::open(&path).ok()?;
        let meta = std::fs::metadata(&path).ok()?;
        let modified = meta.modified().ok()?;
        Some(Self { path, file, len: meta.len(), modified, replaced: false })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn replaced(&mut self) -> bool {
        if self.replaced {
            return true;
        }
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return false;
        };
        let Ok(modified) = meta.modified() else {
            return false;
        };
        if meta.len() == self.len && modified == self.modified {
            return false;
        }
        let Ok(now) = std::fs::read(&self.path) else {
            return false;
        };
        let mut started = Vec::new();
        if self.file.seek(SeekFrom::Start(0)).is_err() || self.file.read_to_end(&mut started).is_err() {
            return false;
        }
        if crate::ids::sha256_hex(&now) == crate::ids::sha256_hex(&started) {
            self.len = meta.len();
            self.modified = modified;
            return false;
        }
        self.replaced = true;
        true
    }

    pub fn stamp(&self) -> Option<Stamp> {
        let meta = std::fs::metadata(&self.path).ok()?;
        let modified = meta.modified().ok()?;
        let bytes = std::fs::read(&self.path).ok()?;
        Some(Stamp { len: meta.len(), modified, hash: crate::ids::sha256_hex(&bytes) })
    }

    pub fn changed_since(&self, stamp: &mut Stamp) -> bool {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return false;
        };
        let Ok(modified) = meta.modified() else {
            return false;
        };
        if meta.len() == stamp.len && modified == stamp.modified {
            return false;
        }
        let Ok(now) = std::fs::read(&self.path) else {
            return false;
        };
        if crate::ids::sha256_hex(&now) == stamp.hash {
            stamp.len = meta.len();
            stamp.modified = modified;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn put(path: &std::path::Path, bytes: &[u8], step: u64) {
        std::fs::write(path, bytes).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + step * 60))
            .unwrap();
    }

    #[test]
    fn exe_watch_flags_new_bytes_only() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("thoth-copy.bin");
        let original = b"original bytes".to_vec();
        put(&exe, &original, 0);
        let mut w = ExeWatch::start(exe.clone()).expect("an existing file is watched");
        assert!(!w.replaced(), "untouched");

        let moved = d.path().join("thoth-copy.old");
        std::fs::rename(&exe, &moved).unwrap();
        assert!(!w.replaced(), "renamed away, nothing at the path yet");

        put(&exe, &original, 1);
        assert!(!w.replaced(), "the same bytes put back");
        assert!(!w.replaced(), "and asked again");

        let other = b"ORIGINAL BYTES".to_vec();
        assert_eq!(other.len(), original.len());
        put(&exe, &other, 2);
        assert!(w.replaced(), "same length, new bytes");

        put(&exe, &original, 3);
        assert!(w.replaced(), "once replaced, always replaced");

        assert!(ExeWatch::start(d.path().join("missing.bin")).is_none());
    }

    #[test]
    fn exe_watch_stamp_changes_for_new_bytes_only() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("thoth-copy.bin");
        put(&exe, b"first bytes", 0);
        let w = ExeWatch::start(exe.clone()).unwrap();
        put(&exe, b"second bytes", 1);
        let mut s = w.stamp().expect("a readable file is stamped");
        assert!(!w.changed_since(&mut s), "untouched");

        std::fs::rename(&exe, d.path().join("thoth-copy.old")).unwrap();
        assert!(w.stamp().is_none());
        assert!(!w.changed_since(&mut s), "nothing at the path");

        put(&exe, b"second bytes", 2);
        assert!(!w.changed_since(&mut s), "the same bytes, a new time");

        put(&exe, b"SECOND BYTES", 2);
        assert!(!w.changed_since(&mut s), "same length and time: the bytes are not read");

        put(&exe, b"SECOND BYTES", 3);
        assert!(w.changed_since(&mut s), "new bytes under a new time");
        assert!(w.changed_since(&mut s), "and still, until a new stamp");
    }
}
