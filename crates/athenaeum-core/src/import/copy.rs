//! One file into the library: copied under a temp name, read back, then given its real name. The seven steps are the
//! contract's (`docs/design/2026-12-21-import.md`, "Copying one file").
//!
//! What must hold at every moment, a crash included: a name with a frame extension only ever stands for a proven copy,
//! no file that was there is replaced, and nothing is written below the source.

use super::models::{ImportCopyStatus, ImportItem};
use super::source::modified_text;
use super::template::{fold, numbered, safe_file_name};
use super::{db, device, known, plan};
use rusqlite::Connection;
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel};
use std::time::Duration;
use xxhash_rust::xxh3::Xxh3;

/// One buffer is read while others are written. Small in tests, so that a small file has a middle.
const BUFFER: usize = if cfg!(test) { 64 * 1024 } else { 4 * 1024 * 1024 };
const BUFFERS: usize = 4;

const CHANGED_SINCE: &str = "The file has changed since the review.";
const CHANGED_DURING: &str = "The file changed during the copy.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Source,
    Library,
}

#[derive(Debug)]
pub(super) enum CopyError {
    Cancelled,
    /// This file cannot be copied, for a reason that says nothing about the next one.
    File(String),
    /// A read or write failed. The run finds out whether it is the file or the drive.
    Io { side: Side, doing: &'static str, error: io::Error },
    /// The catalog did not take a state; nothing may go on without it.
    Store(anyhow::Error),
}

impl From<anyhow::Error> for CopyError {
    fn from(e: anyhow::Error) -> Self {
        Self::Store(e)
    }
}

fn reading(error: io::Error) -> CopyError {
    CopyError::Io { side: Side::Source, doing: "The file could not be read", error }
}

fn writing(error: io::Error) -> CopyError {
    CopyError::Io { side: Side::Library, doing: "The copy could not be written", error }
}

/// The source or the library, and the drive it was on when the run began.
pub(super) struct Root {
    pub path: PathBuf,
    volume: Option<u64>,
}

impl Root {
    pub fn at(path: &Path) -> Self {
        Self { path: path.to_path_buf(), volume: Self::volume_of(path) }
    }

    fn volume_of(path: &Path) -> Option<u64> {
        device::identity(path).map(|(volume, _)| volume)
    }

    /// An error when the folder cannot be listed or is on another drive than it was: the empty folder a drive was
    /// mounted on, or a second card in the same reader, is not it.
    pub fn check(&self) -> io::Result<()> {
        std::fs::read_dir(&self.path)?;
        if Self::volume_of(&self.path) != self.volume {
            return Err(io::Error::new(io::ErrorKind::NotFound, "another drive is there now"));
        }
        Ok(())
    }
}

/// What the copies of one run share.
pub(super) struct Job<'a> {
    pub conn: &'a Connection,
    pub run_id: i64,
    pub source: Root,
    pub library: Root,
    pub cancel: &'a AtomicBool,
    /// Every destination of the run, folded.
    pub names: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Placed {
    /// The library held these bytes already; nothing was written.
    pub adopted: bool,
}

/// Copy one item. On an error its temp file is gone (or its drive is), and its state is the caller's to store.
/// `on_bytes` hears how many bytes of the file have been read; a second attempt starts again from 0.
pub(super) fn copy_item(
    job: &mut Job<'_>,
    item: &ImportItem,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<Placed, CopyError> {
    // 1. The file is the one that was reviewed.
    let mut source = Source::open(item)?;
    let folder = Folder::prepare(job, item)?;
    db::set_unproven(job.conn, item.id, ImportCopyStatus::Copying)?;

    // A name the library has already: the same bytes are adopted, others are stepped around.
    let mut name = Name::planned(&folder);
    let mut hash = None;
    loop {
        match occupant(&folder.file(&name), item)? {
            Occupant::None => break,
            Occupant::Other => {}
            Occupant::SameSize => {
                let own = match &hash {
                    Some(own) => String::clone(own),
                    None => {
                        let own = source.stream(&mut io::sink(), job.cancel, on_bytes)?;
                        source.check(CHANGED_DURING)?;
                        hash.insert(own).clone()
                    }
                };
                if holds(&folder.file(&name), &own, job.cancel)? {
                    let sample = sample(item, &folder.file(&name));
                    let dest = folder.rel(&name);
                    db::set_placed(job.conn, job.run_id, item.id, &own, sample.as_deref(), &dest, true)?;
                    return Ok(Placed { adopted: true });
                }
            }
        }
        name.next(job, item, &folder);
    }

    let mut attempt = 1;
    let (temp, hash) = loop {
        // 2. Under a temp name, to the drive.
        let (temp, mut file) = Temp::create(&folder.temp).map_err(writing)?;
        fault!(TempCreated, &temp.path).map_err(writing)?;
        let copied = source.stream(&mut file, job.cancel, on_bytes)?;
        if let Err(e) = source.modified().and_then(|time| file.set_modified(time)) {
            tracing::warn!(path = %temp.path.display(), error = %e, "the copy could not take the time of its original");
        }
        file.sync_all().map_err(writing)?;
        drop(file);
        fault!(Flushed, &temp.path).map_err(writing)?;

        // 3. The source stood still meanwhile, and says the same each time it is read.
        source.check(CHANGED_DURING)?;
        if hash.as_ref().is_some_and(|before| *before != copied) {
            return Err(CopyError::File(
                "The file reads differently each time. The card or its reader may be failing.".into(),
            ));
        }

        // 4. What the drive holds is what was read.
        match device::hash_from_drive(&temp.path, job.cancel) {
            Ok(Some(on_drive)) if on_drive == copied => break (temp, copied),
            Ok(None) => return Err(CopyError::Cancelled),
            Ok(Some(_)) if attempt == 2 => {
                return Err(CopyError::File(
                    "The copy differed from the original twice. The library's drive may be failing.".into(),
                ));
            }
            Ok(Some(_)) => {
                tracing::warn!(run_id = job.run_id, path = %item.source_path, "import copy damaged, copying again");
            }
            Err(e) if attempt == 2 || device::is_drive_failure(&e) || job.library.check().is_err() => {
                return Err(CopyError::Io { side: Side::Library, doing: "The copy could not be read back", error: e });
            }
            Err(e) => {
                tracing::warn!(run_id = job.run_id, path = %item.source_path, error = %e, "import copy could not be read back, copying again");
            }
        }
        attempt += 1;
        hash = Some(copied);
    };
    fault!(Hashed, &temp.path).map_err(writing)?;

    // 5.
    let sample = sample(item, &temp.path);
    db::set_verified(job.conn, item.id, &hash, sample.as_deref(), &folder.rel(&name))?;
    fault!(VerifiedStored, &temp.path).map_err(writing)?;

    take_name(job, item, &folder, name, temp, &hash, false)
}

/// Steps 6 and 7: a proven temp file gets its real name. `resumed`: an equal file under that name is this item's own,
/// published just before a crash.
fn take_name(
    job: &mut Job<'_>,
    item: &ImportItem,
    folder: &Folder,
    mut name: Name,
    temp: Temp,
    hash: &str,
    resumed: bool,
) -> Result<Placed, CopyError> {
    let adopted = loop {
        let dest = folder.file(&name);
        if publish(&temp.path, &dest).map_err(writing)? {
            break false;
        }
        if matches!(occupant(&dest, item)?, Occupant::SameSize) && holds(&dest, hash, job.cancel)? {
            break !resumed;
        }
        name.next(job, item, folder);
        db::set_destination(job.conn, item.id, &folder.rel(&name))?;
    };
    let dest = folder.file(&name);
    fault!(Published, &dest).map_err(writing)?;
    drop(temp);
    fault!(Unlinked, &dest).map_err(writing)?;
    device::sync_dir(&folder.path);
    fault!(BeforePlaced, &dest).map_err(writing)?;
    db::set_placed(job.conn, job.run_id, item.id, hash, None, &folder.rel(&name), adopted)?;
    Ok(Placed { adopted })
}

/// Bring an item that was `verified` when its run stopped to its end, from whichever of its two names is there. `None`:
/// neither holds the proven bytes any more, and it is to be copied again. Not cancelled: the copy is done, and leaving
/// here could leave a published file nobody knows of.
pub(super) fn finish_verified(job: &mut Job<'_>, item: &ImportItem) -> Result<Option<Placed>, CopyError> {
    static NEVER: AtomicBool = AtomicBool::new(false);
    let Some(hash) = item.full_hash.as_deref() else { return Ok(None) };
    let folder = Folder::prepare(job, item)?;
    let name = Name::planned(&folder);
    if let Some(temp) = Temp::left_over(&folder.temp).map_err(writing)? {
        if holds(&temp.path, hash, &NEVER)? {
            let run_cancel = std::mem::replace(&mut job.cancel, &NEVER);
            let placed = take_name(job, item, &folder, name, temp, hash, true);
            job.cancel = run_cancel;
            return placed.map(Some);
        }
        tracing::warn!(run_id = job.run_id, path = %temp.path.display(), "a proven copy no longer reads the same, copying again");
        return Ok(None);
    }
    let dest = folder.file(&name);
    if matches!(occupant(&dest, item)?, Occupant::SameSize) && holds(&dest, hash, &NEVER)? {
        device::sync_dir(&folder.path);
        db::set_placed(job.conn, job.run_id, item.id, hash, None, &folder.rel(&name), false)?;
        return Ok(Some(Placed { adopted: false }));
    }
    Ok(None)
}

/// Delete what a stopped copy of this item left under its temp name. The name is the item's own; nothing is searched.
pub(super) fn remove_left_over(library: &Path, run_id: i64, item: &ImportItem) -> io::Result<()> {
    let Some((folder, _)) = item.dest_rel.as_deref().and_then(split_checked) else { return Ok(()) };
    let path = below(library, folder).join(temp_name(run_id, item.id));
    // Dropping it deletes it.
    if Temp::left_over(&path)?.is_some() {
        tracing::info!(run_id, path = %path.display(), "unfinished import copy removed");
    }
    Ok(())
}

/// Where the item's copy is, or will be.
pub(super) fn library_path(library: &Path, item: &ImportItem) -> Option<PathBuf> {
    let (folder, name) = split_checked(item.dest_rel.as_deref()?)?;
    Some(below(library, folder).join(name))
}

fn temp_name(run_id: i64, item_id: i64) -> String {
    format!(".{run_id}-{item_id}.athimport")
}

fn below(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').filter(|s| !s.is_empty()).fold(root.to_path_buf(), |at, segment| at.join(segment))
}

/// Folder and file name of a destination. `None` for one that could lead out of the library: the plan never makes one.
fn split_checked(dest_rel: &str) -> Option<(&str, &str)> {
    let plain = |s: &str| !s.is_empty() && s != "." && s != ".." && !s.contains(['\\', ':']);
    if !dest_rel.split('/').all(plain) {
        return None;
    }
    Some(dest_rel.rsplit_once('/').unwrap_or(("", dest_rel)))
}

// ---- the source ----

/// A source file, open for reading only.
struct Source<'a> {
    item: &'a ImportItem,
    path: &'a Path,
    file: File,
}

impl<'a> Source<'a> {
    fn open(item: &'a ImportItem) -> Result<Self, CopyError> {
        let path = Path::new(&item.source_path);
        let file = device::open_sequential(path).map_err(reading)?;
        let source = Self { item, path, file };
        source.check_times(CHANGED_SINCE)?;
        Ok(source)
    }

    /// The path still names the file that was reviewed, and so does the handle the bytes come from.
    fn check_times(&self, changed: &str) -> Result<(), CopyError> {
        for meta in [self.file.metadata(), std::fs::metadata(self.path)] {
            let meta = meta.map_err(reading)?;
            let time = modified_text(&meta).map_err(reading)?;
            if meta.len() as i64 != self.item.size || time != self.item.modified_at {
                return Err(CopyError::File(changed.into()));
            }
        }
        Ok(())
    }

    fn check(&self, changed: &str) -> Result<(), CopyError> {
        if device::is_being_written(self.path).map_err(reading)? {
            return Err(CopyError::File("Another program is writing to the file.".into()));
        }
        self.check_times(changed)
    }

    fn modified(&self) -> io::Result<std::time::SystemTime> {
        self.file.metadata()?.modified()
    }

    /// Send the whole file to `out`; returns the hash of what was read.
    fn stream(
        &mut self,
        out: &mut (impl Write + Send),
        cancel: &AtomicBool,
        on_bytes: &mut dyn FnMut(u64),
    ) -> Result<String, CopyError> {
        self.file.rewind().map_err(reading)?;
        let (hash, bytes) = pump(&mut self.file, out, self.path, cancel, on_bytes)?;
        if bytes as i64 != self.item.size {
            return Err(CopyError::File(CHANGED_DURING.into()));
        }
        Ok(hash)
    }
}

/// Copy `from` to `to`, reading the next buffer while the last is written. The hash is taken of each buffer before it
/// is handed over, so damage on the way out, in memory included, shows when the copy is read back.
fn pump(
    from: &mut impl Read,
    to: &mut (impl Write + Send),
    path: &Path,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(String, u64), CopyError> {
    let (full_in, full_out) = sync_channel::<(Vec<u8>, usize)>(BUFFERS);
    let (empty_in, empty_out) = channel::<Vec<u8>>();
    for _ in 0..BUFFERS {
        // The receiver is alive: it is dropped below.
        let _ = empty_in.send(vec![0; BUFFER]);
    }
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> io::Result<()> {
            for (buffer, n) in full_out {
                to.write_all(&buffer[..n])?;
                // Nobody takes it back once the source has been read to its end.
                let _ = empty_in.send(buffer);
            }
            to.flush()
        });
        let mut hasher = Xxh3::new();
        let mut total = 0u64;
        let read = loop {
            if cancel.load(Ordering::SeqCst) {
                break Err(CopyError::Cancelled);
            }
            // Closed when the writer has given up; its error is taken below.
            let Ok(mut buffer) = empty_out.recv() else { break Ok(()) };
            let n = match fault!(SourceRead, path).and_then(|()| from.read(&mut buffer)) {
                Ok(0) => break Ok(()),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    // The writer keeps its number of buffers.
                    0
                }
                Err(e) => break Err(reading(e)),
            };
            hasher.update(&buffer[..n]);
            total += n as u64;
            if let Err(e) = fault!(TempWrite, path) {
                break Err(writing(e));
            }
            if full_in.send((buffer, n)).is_err() {
                break Ok(());
            }
            on_bytes(total);
        };
        drop(full_in);
        match writer.join() {
            Ok(Ok(())) => read.map(|()| (format!("{:016x}", hasher.digest()), total)),
            // Cancelled or not, a failed write is worth knowing only when the copy was still wanted.
            Ok(Err(_)) if matches!(read, Err(CopyError::Cancelled)) => Err(CopyError::Cancelled),
            Ok(Err(e)) => Err(writing(e)),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

// ---- the library ----

/// The folder an item goes to, there and safe to write in.
struct Folder {
    path: PathBuf,
    /// Relative to the library, `/` separators.
    rel: String,
    /// The planned file name.
    name: String,
    temp: PathBuf,
}

impl Folder {
    fn prepare(job: &Job<'_>, item: &ImportItem) -> Result<Self, CopyError> {
        let (rel, name) = item
            .dest_rel
            .as_deref()
            .and_then(split_checked)
            .ok_or_else(|| CopyError::File("The file has no place in the library.".into()))?;
        // The library itself is never created: a drive that is gone must not grow a new library on the disk below.
        job.library.check().map_err(|error| CopyError::Io {
            side: Side::Library,
            doing: "The library folder is not there",
            error,
        })?;
        let path = below(&job.library.path, rel);
        let segments: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
        let mut at = job.library.path.clone();
        let mut missing = 0;
        for (n, segment) in segments.iter().enumerate() {
            let next = at.join(segment);
            match std::fs::metadata(&next) {
                Ok(meta) if meta.is_dir() => at = next,
                Ok(_) => return Err(CopyError::File(format!("{} is a file, not a folder.", next.display()))),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    missing = segments.len() - n;
                    break;
                }
                Err(e) => return Err(writing(e)),
            }
        }
        // A link inside the library could lead into the source; new folders below `at` cannot be links.
        if plan::is_within(&at, &job.source.path) {
            return Err(CopyError::File(format!("{} leads into the source folder.", at.display())));
        }
        for segment in &segments[segments.len() - missing..] {
            let next = at.join(segment);
            // One level at a time: with the library gone this fails, where `create_dir_all` would build it anew.
            match std::fs::create_dir(&next) {
                Ok(()) => device::sync_dir(&at),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && next.is_dir() => {}
                Err(e) => return Err(writing(e)),
            }
            at = next;
        }
        let temp = path.join(temp_name(job.run_id, item.id));
        Ok(Self { path, rel: rel.to_string(), name: name.to_string(), temp })
    }

    fn file(&self, name: &Name) -> PathBuf {
        self.path.join(&name.current)
    }

    fn rel(&self, name: &Name) -> String {
        if self.rel.is_empty() { name.current.clone() } else { format!("{}/{}", self.rel, name.current) }
    }
}

/// The name an item asks for: the planned one, then the numbered ones of the clash rule.
struct Name {
    current: String,
    /// The number of `current`; 0 = the plan's choice.
    n: usize,
}

impl Name {
    fn planned(folder: &Folder) -> Self {
        Self { current: folder.name.clone(), n: 0 }
    }

    /// The next name that no other item of the run is to get. Whether it is free on disk is not asked here.
    fn next(&mut self, job: &mut Job<'_>, item: &ImportItem, folder: &Folder) {
        let own = safe_file_name(&item.file_name);
        loop {
            self.n += 1;
            self.current = numbered(&own, self.n);
            let key = fold(&folder.rel(self));
            if self.current != folder.name && job.names.insert(key) {
                return;
            }
        }
    }
}

enum Occupant {
    None,
    /// A regular file that may hold the item's bytes.
    SameSize,
    /// Another file, a folder, a link, or the source file itself under a second name.
    Other,
}

fn occupant(path: &Path, item: &ImportItem) -> Result<Occupant, CopyError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Occupant::None),
        Err(e) => return Err(writing(e)),
    };
    if !meta.is_file() || meta.len() as i64 != item.size {
        return Ok(Occupant::Other);
    }
    // One file under two names is one copy, not two.
    let own = device::identity(Path::new(&item.source_path));
    if own.is_some() && own == device::identity(path) {
        return Ok(Occupant::Other);
    }
    Ok(Occupant::SameSize)
}

/// Whether the library file at `path` has this hash. A file that cannot be read does not.
fn holds(path: &Path, hash: &str, cancel: &AtomicBool) -> Result<bool, CopyError> {
    match device::hash_from_drive(path, cancel) {
        Ok(Some(found)) => Ok(found == hash),
        Ok(None) => Err(CopyError::Cancelled),
        Err(e) if device::is_drive_failure(&e) => Err(writing(e)),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "library file could not be compared");
            Ok(false)
        }
    }
}

/// The sampled hash the already-imported check compares by, read from the copy unless the scan has it.
fn sample(item: &ImportItem, copy: &Path) -> Option<String> {
    item.sample_hash.clone().or_else(|| known::sample_of(copy))
}

/// Give `temp` the name `dest`. `false` when the name is taken, by whatever; it is never replaced.
fn publish(temp: &Path, dest: &Path) -> io::Result<bool> {
    let linked = fault!(HardLink, dest).and_then(|()| std::fs::hard_link(temp, dest));
    let done = match linked {
        Ok(()) => return Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => {
            tracing::debug!(path = %dest.display(), error = %e, "hard link not possible, publishing with a rename");
            retrying(|| device::rename_new(temp, dest))
        }
    };
    match done {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// A file under its temp name, deleted when dropped.
struct Temp {
    path: PathBuf,
}

impl Temp {
    fn create(path: &Path) -> io::Result<(Self, File)> {
        let open = || OpenOptions::new().write(true).create_new(true).open(path);
        let file = match open() {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                // The name is made of this run and item, so it is what an earlier try of theirs left.
                tracing::warn!(path = %path.display(), "unfinished import copy in the way, removed");
                drop(Self::left_over(path)?);
                open()?
            }
            opened => opened?,
        };
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if let Err(e) = device::bypass_cache(&file) {
            tracing::debug!(path = %path.display(), error = %e, "import copy is written through the system cache");
        }
        Ok((Self { path: path.to_path_buf() }, file))
    }

    fn left_over(path: &Path) -> io::Result<Option<Self>> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => Ok(Some(Self { path: path.to_path_buf() })),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        match retrying(|| std::fs::remove_file(&self.path)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            // The end of the run and a resume try again.
            Err(e) => tracing::warn!(path = %self.path.display(), error = %e, "import temp file could not be removed"),
        }
    }
}

/// A virus scanner opens a new file the moment it is closed, and Windows then refuses to rename or delete it.
fn retrying(act: impl Fn() -> io::Result<()>) -> io::Result<()> {
    for wait in [20, 80, 300] {
        match act() {
            Err(e) if cfg!(windows) && (e.kind() == io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32)) => {
                std::thread::sleep(Duration::from_millis(wait));
            }
            done => return done,
        }
    }
    act()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(from: &mut impl Read, to: &mut (impl Write + Send), cancel: &AtomicBool) -> Result<(String, u64), CopyError> {
        pump(from, to, Path::new(""), cancel, &mut |_| {})
    }

    #[test]
    fn the_pump_moves_every_byte_and_hashes_what_it_read() {
        for len in [0, 1, BUFFER - 1, BUFFER, BUFFER + 1, BUFFER * (2 * BUFFERS + 1) + 77] {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 7 % 253) as u8).collect();
            let mut out = Vec::new();
            let (hash, n) = run(&mut &bytes[..], &mut out, &AtomicBool::new(false)).unwrap();
            assert!(out == bytes, "{len}");
            assert_eq!((hash, n), (format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&bytes)), len as u64));
        }
    }

    struct Broken(usize);

    impl Write for Broken {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.0 == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.0 -= 1;
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The writer's own error comes back whenever it happens, the last buffer included, and nothing hangs.
    #[test]
    fn a_writer_that_fails_ends_the_pump_with_its_error() {
        let bytes = vec![1u8; BUFFER * 12];
        for good in [0, 1, 5, 11] {
            match run(&mut &bytes[..], &mut Broken(good), &AtomicBool::new(false)) {
                Err(CopyError::Io { side: Side::Library, error, .. }) => assert!(device::is_full(&error)),
                other => panic!("{good}: {other:?}"),
            }
        }
        assert!(matches!(run(&mut &bytes[..], &mut Broken(0), &AtomicBool::new(true)), Err(CopyError::Cancelled)));
    }

    #[test]
    fn a_destination_cannot_leave_the_library() {
        for bad in ["../x.fits", "a/../../x.fits", "/x.fits", "a//x.fits", "C:/x.fits", "a\\..\\x.fits", "", "a/"] {
            assert!(split_checked(bad).is_none(), "{bad}");
        }
        assert_eq!(split_checked("a/b/x.fits"), Some(("a/b", "x.fits")));
        assert_eq!(split_checked("x.fits"), Some(("", "x.fits")));
    }
}
