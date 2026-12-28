//! What a safe copy asks of the operating system and `std` does not offer: reading a file back from its drive, giving
//! a file a name without replacing another, telling one drive from the next, and what an error says about a drive.

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use xxhash_rust::xxh3::Xxh3;

/// The unit unbuffered reads are aligned to, in memory and in length. A sector is 512 or 4096 bytes; a multiple does.
const ALIGN: usize = 64 * 1024;
const READ_BUFFER: usize = if cfg!(test) { ALIGN } else { 4 * 1024 * 1024 };

// ---- reading back ----

/// The hash of `package::xxh3_full_file`, read from the drive and not from the copy of the file the system keeps in
/// memory after a write, which would show the bytes that were meant to be written. `None` = cancelled.
///
/// Where the file system refuses an uncached read, the read is a normal one and the
/// log says so. What a drive or a file server answers from its own memory cannot be told from here.
pub(super) fn hash_from_drive(path: &Path, cancel: &AtomicBool) -> io::Result<Option<String>> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_NO_BUFFERING, FILE_FLAG_SEQUENTIAL_SCAN};
        let uncached = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN)
            .open(path)
            .and_then(|f| hash_file(f, true, cancel));
        match uncached {
            // Only a refusal of the way of reading: a drive that reports damage must not be asked again through the
            // cache, which would answer from memory.
            Err(e) if refuses_uncached(&e) => read_back_is_cached(path, &e),
            done => return done,
        }
    }
    let file = File::open(path)?;
    #[cfg(not(windows))]
    if let Err(e) = bypass_cache(&file) {
        read_back_is_cached(path, &e);
    }
    hash_file(file, false, cancel)
}

/// Said once at `info`: on such a drive it is so for every file.
fn read_back_is_cached(path: &Path, error: &io::Error) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if SAID.swap(true, Ordering::Relaxed) {
        tracing::debug!(path = %path.display(), %error, "import read-back goes through the system cache");
    } else {
        tracing::info!(path = %path.display(), %error, "import read-back goes through the system cache");
    }
}

#[cfg(windows)]
fn refuses_uncached(e: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::{
        ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_SUPPORTED,
    };
    let refusals = [ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_SUPPORTED];
    e.kind() == io::ErrorKind::Unsupported || e.raw_os_error().is_some_and(|code| refusals.contains(&(code as u32)))
}

/// Drop the file's pages from memory, so that they are read again. Only clean ones go, hence the flush.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn bypass_cache(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    file.sync_data()?;
    // SAFETY: the descriptor is open for the length of the call, which takes no pointers.
    match unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) } {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code)),
    }
}

/// Reads and writes through this handle leave the file cache alone. Pages already in it may still answer a read, so
/// [`super::copy`] asks for this on the handle it writes through as well.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn bypass_cache(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for the length of the call, which takes no pointers.
    match unsafe { libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "android", target_os = "macos", target_os = "ios")))]
fn bypass_cache(_file: &File) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn hash_file(mut file: File, uncached: bool, cancel: &AtomicBool) -> io::Result<Option<String>> {
    let len = file.metadata()?.len();
    let mut raw = vec![0u8; READ_BUFFER + ALIGN];
    let start = raw.as_ptr().align_offset(ALIGN);
    let buffer = &mut raw[start..start + READ_BUFFER];
    let mut hasher = Xxh3::new();
    let mut total = 0u64;
    while total < len {
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
        // An uncached read must start on a sector, so a short one is only right at the end of the file.
        if uncached && total % 4096 != 0 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "a read ended inside a sector"));
        }
        let n = match file.read(buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buffer[..n]);
        total += n as u64;
    }
    Ok(Some(format!("{:016x}", hasher.digest())))
}

// ---- names ----

/// Rename `from` to `to`; `AlreadyExists` when `to` is taken, which is then left alone.
#[cfg(windows)]
pub(super) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
    let (from, to) = (wide(from)?, wide(to)?);
    // `std::fs::rename` replaces; without MOVEFILE_REPLACE_EXISTING this call does not.
    // SAFETY: both are NUL-terminated UTF-16 strings alive across the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The path as the wide functions take it at any length (`std` does this for its own calls).
#[cfg(windows)]
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let full = std::path::absolute(path)?;
    let text: Vec<u16> = full.as_os_str().encode_wide().collect();
    let starts = |prefix: &str| text.starts_with(&prefix.encode_utf16().collect::<Vec<_>>());
    let mut out: Vec<u16> = if starts(r"\\?\") || starts(r"\\.\") {
        text
    } else if starts(r"\\") {
        r"\\?\UNC\".encode_utf16().chain(text[2..].iter().copied()).collect()
    } else {
        r"\\?\".encode_utf16().chain(text).collect()
    };
    if out.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the path contains a NUL"));
    }
    out.push(0);
    Ok(out)
}

/// Rename `from` to `to`; `AlreadyExists` when `to` is taken, which is then left alone. Where neither the system nor
/// the file system can do that in one step it is a check and a rename.
#[cfg(unix)]
pub(super) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    // The last two are one number on Linux and two on macOS.
    let refusals = [libc::ENOSYS, libc::EINVAL, libc::ENOTSUP, libc::EOPNOTSUPP];
    match rename_exclusive(from, to) {
        Err(e) if e.raw_os_error().is_some_and(|code| refusals.contains(&code)) => {
            tracing::debug!(path = %to.display(), error = %e, "no exclusive rename here, checking before it");
            match std::fs::symlink_metadata(to) {
                Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::rename(from, to),
                Err(e) => Err(e),
            }
        }
        done => done,
    }
}

#[cfg(unix)]
#[allow(unused_variables)]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let from = CString::new(from.as_os_str().as_bytes())?;
        let to = CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: both are NUL-terminated strings alive across the call.
        #[cfg(target_os = "linux")]
        let done = unsafe {
            const RENAME_NOREPLACE: libc::c_uint = 1;
            let cwd = libc::AT_FDCWD;
            libc::syscall(libc::SYS_renameat2, cwd, from.as_ptr(), cwd, to.as_ptr(), RENAME_NOREPLACE) == 0
        };
        // SAFETY: as above.
        #[cfg(target_os = "macos")]
        let done = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) == 0 };
        if done { Ok(()) } else { Err(io::Error::last_os_error()) }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    Err(io::Error::from_raw_os_error(libc::ENOSYS))
}

/// Make a new name in `dir` survive a power loss. Windows has no such call for a folder; NTFS keeps names in its log.
pub(super) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Err(e) = File::open(dir).and_then(|d| d.sync_all()) {
        tracing::warn!(path = %dir.display(), error = %e, "library folder could not be flushed");
    }
    #[cfg(not(unix))]
    let _ = dir;
}

// ---- which drive, which file ----

/// The volume a path is on and the file's number there. `None` when the system does not say.
#[cfg(unix)]
pub(super) fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    #[allow(clippy::unnecessary_cast)]
    Some((meta.dev() as u64, meta.ino() as u64))
}

#[cfg(windows)]
pub(super) fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    };
    // The flag opens folders too; no access is asked for beyond the attributes.
    let file = OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path).ok()?;
    // SAFETY: a plain data structure, valid when zeroed.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open and `info` is valid for writing, both across the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return None;
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some((u64::from(info.dwVolumeSerialNumber), index))
}

#[cfg(not(any(unix, windows)))]
pub(super) fn identity(_path: &Path) -> Option<(u64, u64)> {
    None
}

/// Whether a program holds the file open for writing. Windows settles a file's time only when its writer closes it, so
/// until then an unchanged time proves nothing. Elsewhere every write sets it.
pub(super) fn is_being_written(path: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        // Refused while a handle with write access is open; ours is closed again at once.
        match OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).open(path) {
            Ok(_) => Ok(false),
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(true),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(false)
    }
}

/// Open for one read from start to end.
pub(super) fn open_sequential(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_SEQUENTIAL_SCAN);
    }
    options.open(path)
}

// ---- what an error says ----

pub(super) fn is_full(e: &io::Error) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL};
        if e.raw_os_error().is_some_and(|c| [ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL].contains(&(c as u32))) {
            return true;
        }
    }
    matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)
}

/// The drive or the network is at fault, not the one file: the next file would fail the same way.
pub(super) fn is_drive_failure(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    if matches!(
        e.kind(),
        ReadOnlyFilesystem | StaleNetworkFileHandle | NetworkDown | NetworkUnreachable | HostUnreachable
            | NotConnected | ConnectionAborted | ConnectionReset | TimedOut
    ) {
        return true;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::*;
        let codes = [
            ERROR_NOT_READY, ERROR_WRITE_PROTECT, ERROR_WRONG_DISK, ERROR_GEN_FAILURE, ERROR_BAD_NETPATH,
            ERROR_DEV_NOT_EXIST, ERROR_UNEXP_NET_ERR, ERROR_NETNAME_DELETED, ERROR_BAD_NET_NAME, ERROR_NO_SUCH_DEVICE,
            ERROR_FILE_INVALID, ERROR_MEDIA_CHANGED, ERROR_NO_MEDIA_IN_DRIVE, ERROR_DEVICE_NOT_CONNECTED,
            ERROR_DEVICE_REMOVED,
        ];
        e.raw_os_error().is_some_and(|c| codes.contains(&(c as u32)))
    }
    #[cfg(unix)]
    {
        matches!(e.raw_os_error(), Some(libc::ENODEV | libc::ENXIO | libc::ESHUTDOWN | libc::EHOSTDOWN))
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_read_back_hash_is_the_apps_full_hash_at_every_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.bin");
        for len in [0, 1, 511, 4096, 4097, ALIGN - 1, ALIGN, ALIGN + 1, 3 * ALIGN + 12_345] {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
            std::fs::write(&path, &bytes).unwrap();
            let hash = hash_from_drive(&path, &AtomicBool::new(false)).unwrap().unwrap();
            assert_eq!(hash, crate::package::xxh3_full_file(&path).unwrap(), "{len}");
        }
        assert_eq!(hash_from_drive(&path, &AtomicBool::new(true)).unwrap(), None);
    }

    /// On this computer's temp folder the read must really be an uncached one, not the fallback.
    #[cfg(windows)]
    #[test]
    fn windows_reads_a_file_of_any_length_uncached() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_NO_BUFFERING;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.bin");
        std::fs::write(&path, vec![7u8; 2 * ALIGN + 333]).unwrap();
        let file = OpenOptions::new().read(true).custom_flags(FILE_FLAG_NO_BUFFERING).open(&path).unwrap();
        let hash = hash_file(file, true, &AtomicBool::new(false)).unwrap().unwrap();
        assert_eq!(hash, crate::package::xxh3_full_file(&path).unwrap());
    }

    /// Damage the drive reports must not be read around.
    #[cfg(windows)]
    #[test]
    fn only_a_refusal_falls_back_to_a_cached_read() {
        use windows_sys::Win32::Foundation::{ERROR_CRC, ERROR_INVALID_PARAMETER, ERROR_IO_DEVICE};
        let os = |code: u32| io::Error::from_raw_os_error(code as i32);
        assert!(refuses_uncached(&os(ERROR_INVALID_PARAMETER)));
        assert!(!refuses_uncached(&os(ERROR_CRC)) && !refuses_uncached(&os(ERROR_IO_DEVICE)));
    }

    #[test]
    fn a_rename_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("c"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        assert_eq!(rename_new(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()));
        rename_new(&a, &c).unwrap();
        assert_eq!(std::fs::read(&c).unwrap(), b"a");
        assert!(!a.exists());
    }

    #[test]
    fn one_file_under_two_names_is_one_file() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("c"));
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&c, b"x").unwrap();
        std::fs::hard_link(&a, &b).unwrap();
        assert!(identity(&a).is_some());
        assert_eq!(identity(&a), identity(&b));
        assert_ne!(identity(&a), identity(&c));
        assert_eq!(identity(&a).unwrap().0, identity(dir.path()).unwrap().0);
        assert_eq!(identity(&dir.path().join("gone")), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_open_for_writing_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.bin");
        let writer = File::create(&path).unwrap();
        assert!(is_being_written(&path).unwrap());
        drop(writer);
        let _reader = File::open(&path).unwrap();
        assert!(!is_being_written(&path).unwrap());
    }
}
