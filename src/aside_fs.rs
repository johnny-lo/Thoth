use crate::worktree::LinkCleanupError;
use std::path::{Path, PathBuf};

pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    imp::rename_noreplace(from, to)
}

pub(crate) fn remove_dir_links_inside(root: &Path) -> Result<usize, LinkCleanupError> {
    imp::remove_dir_links_inside(root)
}

pub(crate) enum GitEntry {
    Absent,
    File(Vec<u8>),
    Other,
}

pub(crate) fn git_entry(dir: &Path, limit: u64) -> GitEntry {
    imp::git_entry(&dir.join(".git"), limit)
}

pub(crate) fn absent(path: &Path) -> bool {
    imp::absent(path)
}

pub(crate) fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn read_capped(file: std::fs::File, limit: u64) -> GitEntry {
    use std::io::Read;
    let mut bytes = Vec::new();
    match file.take(limit + 1).read_to_end(&mut bytes) {
        Ok(_) if bytes.len() as u64 <= limit => GitEntry::File(bytes),
        _ => GitEntry::Other,
    }
}

pub(crate) fn plain(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        let b = rest.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
            return PathBuf::from(rest);
        }
    }
    path
}

#[cfg(windows)]
mod imp {
    use crate::worktree::LinkCleanupError;
    use std::ffi::OsString;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::{FileTypeExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, GetFinalPathNameByHandleW, MoveFileExW, SetFileInformationByHandle, DELETE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, VOLUME_NAME_DOS,
    };

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    pub(super) fn git_entry(path: &Path, limit: u64) -> super::GitEntry {
        use std::os::windows::fs::MetadataExt;
        let file = match OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return super::GitEntry::Absent,
            Err(_) => return super::GitEntry::Other,
        };
        match file.metadata() {
            Ok(m) if m.file_attributes() & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0 => {
                super::read_capped(file, limit)
            }
            _ => super::GitEntry::Other,
        }
    }

    pub(super) fn absent(path: &Path) -> bool {
        use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
        match OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
        {
            Ok(_) => false,
            Err(e) => matches!(
                e.raw_os_error(),
                Some(code) if code == ERROR_FILE_NOT_FOUND as i32 || code == ERROR_PATH_NOT_FOUND as i32
            ),
        }
    }

    pub(super) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
        let (f, t) = (wide(from), wide(to));
        // SAFETY: both arguments are NUL-terminated UTF-16 strings that outlive the call.
        let ok = unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), 0) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn open_entry(path: &Path, access: u32) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    }

    fn final_path(f: &File) -> io::Result<PathBuf> {
        let mut buf = vec![0u16; 512];
        loop {
            // SAFETY: the handle is open for the call and `buf` holds `buf.len()` writable u16s.
            let n = unsafe {
                GetFinalPathNameByHandleW(
                    f.as_raw_handle(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
                )
            } as usize;
            if n == 0 {
                return Err(io::Error::last_os_error());
            }
            if n < buf.len() {
                buf.truncate(n);
                return Ok(PathBuf::from(OsString::from_wide(&buf)));
            }
            buf.resize(n + 1, 0);
        }
    }

    fn delete_opened(f: &File) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the handle is open with DELETE access and `info` is a live
        // FILE_DISPOSITION_INFO of the size passed.
        let ok = unsafe {
            SetFileInformationByHandle(
                f.as_raw_handle(),
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn directly_in(f: &File, parent: &Path, path: &Path) -> Result<(), LinkCleanupError> {
        let at = final_path(f).map_err(|e| LinkCleanupError::new(path, "reading its location failed", e))?;
        if at.parent() == Some(parent) {
            Ok(())
        } else {
            Err(LinkCleanupError::new(
                path,
                "refusing",
                format!("it resolves to {}, outside the folder being cleaned", at.display()),
            ))
        }
    }

    fn changed(path: &Path) -> LinkCleanupError {
        LinkCleanupError::new(path, "refusing", "the entry changed while it was looked at")
    }

    pub(super) fn remove_dir_links_inside(root: &Path) -> Result<usize, LinkCleanupError> {
        let top = open_entry(root, FILE_READ_ATTRIBUTES)
            .map_err(|e| LinkCleanupError::new(root, "reading the directory failed", e))?;
        let meta = top.metadata().map_err(|e| LinkCleanupError::new(root, "reading metadata failed", e))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(LinkCleanupError::new(root, "refusing", "the folder is not a plain directory"));
        }
        let at = final_path(&top).map_err(|e| LinkCleanupError::new(root, "reading its location failed", e))?;
        let mut removed = 0;
        walk(root, &at, &mut removed)?;
        drop(top);
        Ok(removed)
    }

    fn walk(dir: &Path, dir_at: &Path, removed: &mut usize) -> Result<(), LinkCleanupError> {
        let entries =
            std::fs::read_dir(dir).map_err(|e| LinkCleanupError::new(dir, "reading the directory failed", e))?;
        for entry in entries {
            let entry = entry.map_err(|e| LinkCleanupError::new(dir, "reading the directory failed", e))?;
            if entry.file_name() == ".git" {
                continue;
            }
            let path = entry.path();
            let ft = std::fs::symlink_metadata(&path)
                .map_err(|e| LinkCleanupError::new(&path, "reading metadata failed", e))?
                .file_type();
            if ft.is_symlink_dir() {
                let link = open_entry(&path, DELETE | FILE_READ_ATTRIBUTES)
                    .map_err(|e| LinkCleanupError::new(&path, "removing the link failed", e))?;
                directly_in(&link, dir_at, &path)?;
                let now = link.metadata().map_err(|e| LinkCleanupError::new(&path, "reading metadata failed", e))?;
                if !now.file_type().is_symlink_dir() {
                    return Err(changed(&path));
                }
                delete_opened(&link).map_err(|e| LinkCleanupError::new(&path, "removing the link failed", e))?;
                drop(link);
                *removed += 1;
            } else if ft.is_dir() {
                let child = open_entry(&path, FILE_READ_ATTRIBUTES)
                    .map_err(|e| LinkCleanupError::new(&path, "reading the directory failed", e))?;
                directly_in(&child, dir_at, &path)?;
                let now = child.metadata().map_err(|e| LinkCleanupError::new(&path, "reading metadata failed", e))?;
                if now.file_type().is_symlink() || !now.is_dir() {
                    return Err(changed(&path));
                }
                let child_at =
                    final_path(&child).map_err(|e| LinkCleanupError::new(&path, "reading its location failed", e))?;
                walk(&path, &child_at, removed)?;
                drop(child);
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use crate::worktree::LinkCleanupError;
    use std::ffi::{CStr, CString, OsStr};
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn c_path(p: &Path) -> io::Result<CString> {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the path holds a NUL byte"))
    }

    pub(super) fn git_entry(path: &Path, limit: u64) -> super::GitEntry {
        let Ok(c) = c_path(path) else {
            return super::GitEntry::Other;
        };
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC;
        // SAFETY: `c` is a NUL-terminated string that outlives the call.
        let fd = match owned(unsafe { libc::open(c.as_ptr(), flags) }) {
            Ok(fd) => fd,
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => return super::GitEntry::Absent,
            Err(_) => return super::GitEntry::Other,
        };
        let file = std::fs::File::from(fd);
        match file.metadata() {
            Ok(m) if m.file_type().is_file() => super::read_capped(file, limit),
            _ => super::GitEntry::Other,
        }
    }

    pub(super) fn absent(path: &Path) -> bool {
        let Ok(c) = c_path(path) else {
            return false;
        };
        matches!(
            stat_at(libc::AT_FDCWD, &c, libc::AT_SYMLINK_NOFOLLOW),
            Err(e) if e.raw_os_error() == Some(libc::ENOENT)
        )
    }

    pub(super) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
        let (f, t) = (c_path(from)?, c_path(to)?);
        // SAFETY: both arguments are NUL-terminated strings that outlive the call.
        let r = unsafe {
            libc::renameat2(libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), libc::RENAME_NOREPLACE)
        };
        if r == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn owned(fd: libc::c_int) -> io::Result<OwnedFd> {
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` is a descriptor the caller just opened and nobody else owns.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    const DIR_FLAGS: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    fn open_at(dir: RawFd, name: &CStr) -> io::Result<OwnedFd> {
        // SAFETY: `dir` is an open directory descriptor and `name` a NUL-terminated string.
        owned(unsafe { libc::openat(dir, name.as_ptr(), DIR_FLAGS) })
    }

    fn stat_at(dir: RawFd, name: &CStr, flags: libc::c_int) -> io::Result<libc::stat> {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `dir` is an open directory descriptor, `name` a NUL-terminated
        // string and `st` room for one stat structure.
        let r = unsafe { libc::fstatat(dir, name.as_ptr(), st.as_mut_ptr(), flags) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fstatat succeeded, so it filled `st`.
        Ok(unsafe { st.assume_init() })
    }

    fn names(dir: RawFd) -> io::Result<Vec<CString>> {
        // SAFETY: `dir` is an open descriptor; the duplicate is handed to the stream below.
        let dup = owned(unsafe { libc::fcntl(dir, libc::F_DUPFD_CLOEXEC, 0) })?;
        let raw = dup.as_raw_fd();
        // SAFETY: `raw` is an open directory descriptor; on success the stream owns it.
        let stream = unsafe { libc::fdopendir(raw) };
        if stream.is_null() {
            return Err(io::Error::last_os_error());
        }
        std::mem::forget(dup);
        let mut out = Vec::new();
        let read = loop {
            // SAFETY: errno is thread-local, and readdir reports errors only through it.
            unsafe { *libc::__errno_location() = 0 };
            // SAFETY: `stream` is an open directory stream used by this thread only.
            let entry = unsafe { libc::readdir(stream) };
            if entry.is_null() {
                let e = io::Error::last_os_error();
                break if e.raw_os_error() == Some(0) { Ok(()) } else { Err(e) };
            }
            // SAFETY: a returned entry's `d_name` is a NUL-terminated name valid until the next readdir.
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            if name.to_bytes() != b"." && name.to_bytes() != b".." {
                out.push(name.to_owned());
            }
        };
        // SAFETY: `stream` is open and closed exactly once, here.
        unsafe { libc::closedir(stream) };
        read.map(|()| out)
    }

    fn unlink_at(dir: RawFd, name: &CStr) -> io::Result<()> {
        // SAFETY: `dir` is an open directory descriptor and `name` a NUL-terminated string.
        let r = unsafe { libc::unlinkat(dir, name.as_ptr(), 0) };
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub(super) fn remove_dir_links_inside(root: &Path) -> Result<usize, LinkCleanupError> {
        let c = c_path(root).map_err(|e| LinkCleanupError::new(root, "reading the directory failed", e))?;
        // SAFETY: `c` is a NUL-terminated string that outlives the call.
        let top = owned(unsafe { libc::open(c.as_ptr(), DIR_FLAGS) })
            .map_err(|e| LinkCleanupError::new(root, "reading the directory failed", e))?;
        let mut removed = 0;
        walk(&top, root, &mut removed)?;
        Ok(removed)
    }

    fn walk(dir: &OwnedFd, shown: &Path, removed: &mut usize) -> Result<(), LinkCleanupError> {
        let fd = dir.as_raw_fd();
        let names = names(fd).map_err(|e| LinkCleanupError::new(shown, "reading the directory failed", e))?;
        for name in names {
            if name.to_bytes() == b".git" {
                continue;
            }
            let path = shown.join(OsStr::from_bytes(name.to_bytes()));
            let st = stat_at(fd, &name, libc::AT_SYMLINK_NOFOLLOW)
                .map_err(|e| LinkCleanupError::new(&path, "reading metadata failed", e))?;
            match st.st_mode & libc::S_IFMT {
                libc::S_IFLNK => {
                    let to_dir = match stat_at(fd, &name, 0) {
                        Ok(t) => t.st_mode & libc::S_IFMT == libc::S_IFDIR,
                        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) => true,
                        Err(e) => return Err(LinkCleanupError::new(&path, "reading the link's target failed", e)),
                    };
                    if to_dir {
                        unlink_at(fd, &name).map_err(|e| LinkCleanupError::new(&path, "removing the link failed", e))?;
                        *removed += 1;
                    }
                }
                libc::S_IFDIR => {
                    let child = open_at(fd, &name)
                        .map_err(|e| LinkCleanupError::new(&path, "reading the directory failed", e))?;
                    walk(&child, &path, removed)?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use crate::worktree::LinkCleanupError;
    use std::path::Path;

    pub(super) fn git_entry(path: &Path, _limit: u64) -> super::GitEntry {
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => super::GitEntry::Absent,
            _ => super::GitEntry::Other,
        }
    }

    pub(super) fn absent(_path: &Path) -> bool {
        false
    }

    pub(super) fn rename_noreplace(_from: &Path, _to: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "this system offers no rename that refuses to replace its destination",
        ))
    }

    pub(super) fn remove_dir_links_inside(root: &Path) -> Result<usize, LinkCleanupError> {
        crate::worktree::remove_dir_links(root)
    }
}
