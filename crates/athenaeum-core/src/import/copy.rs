//! One file into the library, or from there to the second folder: copied under a temp name, read back, then given its
//! real name. The seven steps are the contract's (`docs/design/2026-12-21-import.md`, "Copying one file").
//!
//! What must hold at every moment, a crash included: a name with a frame extension only ever stands for a proven copy,
//! no file that was there is replaced, and nothing is written below the source, nor below the library for a second copy.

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

/// The three places of an import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Source,
    Library,
    Second,
}

#[derive(Debug)]
pub(super) enum CopyError {
    Cancelled,
    /// This file cannot be copied, for a reason that says nothing about the next one.
    File(String),
    /// What it was to be read from is not, or no longer, what it must be. Another place may still have the bytes.
    Origin(String),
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

fn reading(side: Side) -> impl Fn(io::Error) -> CopyError {
    move |error| CopyError::Io { side, doing: "The file could not be read", error }
}

fn writing(side: Side) -> impl Fn(io::Error) -> CopyError {
    move |error| CopyError::Io { side, doing: "The copy could not be written", error }
}

/// One of the places, and the drive it was on when the run began.
pub(super) struct Root {
    pub path: PathBuf,
    volume: Option<u64>,
}

impl Root {
    pub fn at(path: &Path) -> Self {
        Self { path: path.to_path_buf(), volume: Self::volume_of(path) }
    }

    fn volume_of(path: &Path) -> Option<u64> {
        #[cfg(test)]
        if tests::ELSEWHERE.with(|e| e.borrow().as_deref() == Some(path)) {
            return Some(0);
        }
        device::identity(path).map(|(volume, _)| volume)
    }

    /// There was no such folder when the run began.
    pub fn was_missing(&self) -> bool {
        self.volume.is_none()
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
    /// Set while the second copies are made: they go there, and are read from the library.
    pub second: Option<Root>,
    pub cancel: &'a AtomicBool,
    /// Every destination of the run in the folder that is written to, folded.
    pub names: HashSet<String>,
}

impl Job<'_> {
    /// Where the copies go.
    fn to(&self) -> (Side, &Root) {
        match &self.second {
            Some(second) => (Side::Second, second),
            None => (Side::Library, &self.library),
        }
    }

    /// Store the name a proven copy asks for, before it is used: a crash then leaves no file whose name nobody knows.
    fn store_name(&self, item: &ImportItem, rel: &str) -> anyhow::Result<()> {
        match self.second {
            Some(_) => db::set_second_destination(self.conn, item.id, rel),
            None => db::set_destination(self.conn, item.id, rel),
        }
    }

    fn store_placed(&self, item: &ImportItem, hash: &str, sample: Option<&str>, rel: &str, adopted: bool) -> anyhow::Result<()> {
        match self.second {
            Some(_) => db::set_second_placed(self.conn, item.id, rel),
            None => db::set_placed(self.conn, self.run_id, item.id, hash, sample, rel, adopted),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Placed {
    /// The folder held these bytes already; nothing was written.
    pub adopted: bool,
}

/// Copy one item from the source into the library. On an error its temp file is gone (or its drive is), and its state is
/// the caller's to store. `on_bytes` hears how many bytes of the file have been read; a second attempt starts again
/// from 0.
pub(super) fn copy_item(
    job: &mut Job<'_>,
    item: &ImportItem,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<Placed, CopyError> {
    // 1. The file is the one that was reviewed.
    let mut source = Original::reviewed(item)?;
    let folder = Folder::prepare(job, item)?;
    db::set_unproven(job.conn, item.id, ImportCopyStatus::Copying)?;

    let mut hash = None;
    let cancel = job.cancel;
    let mut own = || -> Result<String, CopyError> {
        if hash.is_none() {
            let read = source.stream(&mut io::sink(), Side::Library, cancel, on_bytes)?;
            source.check()?;
            hash = Some(read);
        }
        Ok(hash.clone().unwrap_or_default())
    };
    let (name, there) = free_name(job, item, &folder, &mut own)?;
    if let Some(hash) = there {
        let sample = sample(item, &folder.file(&name));
        job.store_placed(item, &hash, sample.as_deref(), &folder.rel(&name), true)?;
        return Ok(Placed { adopted: true });
    }

    let (temp, hash) = write_temp(job, &folder, &mut source, hash, on_bytes)?;

    // 5.
    let sample = sample(item, &temp.path);
    db::set_verified(job.conn, item.id, &hash, sample.as_deref(), &folder.rel(&name))?;
    fault!(VerifiedStored, &temp.path).map_err(writing(Side::Library))?;

    take_name(job, item, &folder, name, temp, &hash, false)
}

/// The same for the second copy of an item the library has. It is read from the library, or from the source where the
/// library's file is not there or not the same any more; what counts is that the bytes have the item's hash.
pub(super) fn copy_second(
    job: &mut Job<'_>,
    item: &ImportItem,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<Placed, CopyError> {
    let Some(hash) = item.full_hash.clone() else {
        return Err(CopyError::File("The checksum of the library's copy is not known.".into()));
    };
    let folder = Folder::prepare(job, item)?;
    let (name, there) = free_name(job, item, &folder, &mut || Ok(hash.clone()))?;
    if there.is_some() {
        job.store_placed(item, &hash, None, &folder.rel(&name), true)?;
        return Ok(Placed { adopted: true });
    }

    let origins = library_files(job, item)?
        .into_iter()
        .map(|path| (Side::Library, path))
        .chain([(Side::Source, PathBuf::from(&item.source_path))]);
    let mut library_error = None;
    let mut reasons = [String::new(), String::new()];
    for (side, path) in origins {
        let written = Original::held_by(side, &path, item)
            .and_then(|mut from| write_temp(job, &folder, &mut from, Some(hash.clone()), on_bytes));
        let why = match written {
            Ok((temp, hash)) => {
                job.store_name(item, &folder.rel(&name))?;
                return take_name(job, item, &folder, name, temp, &hash, false);
            }
            Err(CopyError::Origin(why)) => why,
            Err(CopyError::Io { side: read, doing, error }) if read == side => {
                let why = format!("{doing}: {error}");
                if side == Side::Library && (device::is_drive_failure(&error) || job.library.check().is_err()) {
                    library_error = Some(CopyError::Io { side, doing, error });
                }
                why
            }
            Err(e) => return Err(e),
        };
        tracing::warn!(run_id = job.run_id, path = %path.display(), error = %why, "import file is no origin for its second copy");
        reasons[usize::from(side == Side::Source)] = why;
    }
    // Without the library's drive the next file would fail the same way.
    Err(library_error.unwrap_or_else(|| {
        let [library, source] = reasons.map(|why| why.trim_end_matches('.').to_string());
        CopyError::File(format!("Neither the library's file ({library}) nor the original ({source}) can be copied."))
    }))
}

/// The files that should be the library's copy: where the import put it, and where the app has moved it since.
fn library_files(job: &Job<'_>, item: &ImportItem) -> Result<Vec<PathBuf>, CopyError> {
    let mut out: Vec<PathBuf> = library_path(&job.library.path, item).into_iter().collect();
    if let Some(moved) = item.file_id.map(|id| db::catalog_path(job.conn, id)).transpose()?.flatten() {
        let moved = PathBuf::from(moved);
        if !out.contains(&moved) {
            out.push(moved);
        }
    }
    Ok(out)
}

/// The first name of the item that is free, or that holds its bytes already: then with their hash. A name with other
/// bytes is stepped around. `own` is asked for the item's hash only when a file may hold them.
fn free_name(
    job: &mut Job<'_>,
    item: &ImportItem,
    folder: &Folder,
    own: &mut dyn FnMut() -> Result<String, CopyError>,
) -> Result<(Name, Option<String>), CopyError> {
    let mut name = Name::planned(folder);
    loop {
        match occupant(job, &folder.file(&name), item)? {
            Occupant::None => return Ok((name, None)),
            Occupant::Other => {}
            Occupant::SameSize => {
                let own = own()?;
                if holds(job, &folder.file(&name), &own, job.cancel)? {
                    return Ok((name, Some(own)));
                }
            }
        }
        name.next(job, item, folder);
    }
}

/// Steps 2 to 4: the bytes of `from` in a temp file that read back the same. `hash`: what they must be, when known.
fn write_temp(
    job: &Job<'_>,
    folder: &Folder,
    from: &mut Original,
    mut hash: Option<String>,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(Temp, String), CopyError> {
    let (side, root) = job.to();
    let path = from.path.clone();
    let mut attempt = 1;
    let (temp, hash) = loop {
        // 2. Under a temp name, to the drive.
        let (temp, mut file) = Temp::create(&folder.temp).map_err(writing(side))?;
        fault!(TempCreated, &temp.path).map_err(writing(side))?;
        let copied = from.stream(&mut file, side, job.cancel, on_bytes)?;
        if let Err(e) = from.modified().and_then(|time| file.set_modified(time)) {
            tracing::warn!(path = %temp.path.display(), error = %e, "the copy could not take the time of its original");
        }
        file.sync_all().map_err(writing(side))?;
        drop(file);
        fault!(Flushed, &temp.path).map_err(writing(side))?;

        // 3. What was read stood still meanwhile, and says the same each time it is read.
        from.check()?;
        if hash.as_ref().is_some_and(|before| *before != copied) {
            return Err(CopyError::Origin(from.unlike.into()));
        }

        // 4. What the drive holds is what was read.
        match device::hash_from_drive(&temp.path, job.cancel) {
            Ok(Some(on_drive)) if on_drive == copied => break (temp, copied),
            Ok(None) => return Err(CopyError::Cancelled),
            Ok(Some(_)) if attempt == 2 => {
                let drive = if side == Side::Second { "The second copy's drive" } else { "The library's drive" };
                return Err(CopyError::File(format!(
                    "The copy differed from the original twice. {drive} may be failing."
                )));
            }
            Ok(Some(_)) => {
                tracing::warn!(run_id = job.run_id, path = %path.display(), "import copy damaged, copying again");
            }
            Err(e) if attempt == 2 || device::is_drive_failure(&e) || root.check().is_err() => {
                return Err(CopyError::Io { side, doing: "The copy could not be read back", error: e });
            }
            Err(e) => {
                tracing::warn!(run_id = job.run_id, path = %path.display(), error = %e, "import copy could not be read back, copying again");
            }
        }
        attempt += 1;
        hash = Some(copied);
    };
    fault!(Hashed, &temp.path).map_err(writing(side))?;
    Ok((temp, hash))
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
    let side = job.to().0;
    let adopted = loop {
        let dest = folder.file(&name);
        if publish(&temp.path, &dest).map_err(writing(side))? {
            break false;
        }
        if matches!(occupant(job, &dest, item)?, Occupant::SameSize) && holds(job, &dest, hash, job.cancel)? {
            break !resumed;
        }
        name.next(job, item, folder);
        job.store_name(item, &folder.rel(&name))?;
    };
    let dest = folder.file(&name);
    fault!(Published, &dest).map_err(writing(side))?;
    drop(temp);
    fault!(Unlinked, &dest).map_err(writing(side))?;
    device::sync_dir(&folder.path);
    fault!(BeforePlaced, &dest).map_err(writing(side))?;
    job.store_placed(item, hash, None, &folder.rel(&name), adopted)?;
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
    if let Some(temp) = Temp::left_over(&folder.temp).map_err(writing(Side::Library))? {
        if holds(job, &temp.path, hash, &NEVER)? {
            let run_cancel = std::mem::replace(&mut job.cancel, &NEVER);
            let placed = take_name(job, item, &folder, name, temp, hash, true);
            job.cancel = run_cancel;
            return placed.map(Some);
        }
        tracing::warn!(run_id = job.run_id, path = %temp.path.display(), "a proven copy no longer reads the same, copying again");
        return Ok(None);
    }
    let dest = folder.file(&name);
    if matches!(occupant(job, &dest, item)?, Occupant::SameSize) && holds(job, &dest, hash, &NEVER)? {
        device::sync_dir(&folder.path);
        db::set_placed(job.conn, job.run_id, item.id, hash, None, &folder.rel(&name), false)?;
        return Ok(Some(Placed { adopted: false }));
    }
    Ok(None)
}

/// Delete what a stopped copy of this item left under its temp name in the library or the second folder. The name is the
/// item's own; nothing is searched.
pub(super) fn remove_left_over(root: &Path, run_id: i64, item: &ImportItem) -> io::Result<()> {
    let Some((folder, _)) = item.dest_rel.as_deref().and_then(split_checked) else { return Ok(()) };
    let path = below(root, folder).join(temp_name(run_id, item.id));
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

/// Whether anything at all can be written to a folder that refused one file.
pub(super) fn can_write(root: &Path, run_id: i64) -> bool {
    let tried = Temp::create(&root.join(temp_name(run_id, 0)));
    if let Err(e) = &tried {
        tracing::warn!(run_id, path = %root.display(), error = %e, "import folder refuses every file");
    }
    tried.is_ok()
}

/// Where the item's second copy is, or will be, below its folder.
pub(super) fn second_rel(item: &ImportItem) -> Option<&str> {
    item.second_rel.as_deref().or(item.dest_rel.as_deref())
}

/// The same with the folder.
pub(super) fn second_path(second: &Path, item: &ImportItem) -> Option<PathBuf> {
    let (folder, name) = split_checked(second_rel(item)?)?;
    Some(below(second, folder).join(name))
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

// ---- what a copy is read from ----

/// A file, open for reading only.
struct Original {
    side: Side,
    path: PathBuf,
    file: File,
    size: i64,
    modified_at: String,
    /// What to say of other bytes than expected.
    unlike: &'static str,
}

impl Original {
    fn open(side: Side, path: &Path) -> Result<(File, std::fs::Metadata), CopyError> {
        let file = device::open_sequential(path).map_err(reading(side))?;
        let meta = file.metadata().map_err(reading(side))?;
        Ok((file, meta))
    }

    /// The source file, as it was at the review.
    fn reviewed(item: &ImportItem) -> Result<Self, CopyError> {
        let path = PathBuf::from(&item.source_path);
        let (file, _) = Self::open(Side::Source, &path)?;
        let source = Self {
            side: Side::Source,
            path,
            file,
            size: item.size,
            modified_at: item.modified_at.clone(),
            unlike: "The file reads differently each time. The card or its reader may be failing.",
        };
        source.check_times(CHANGED_SINCE)?;
        Ok(source)
    }

    /// A file that should hold the item's bytes. Its time may be any, as long as it stays: the hash decides.
    fn held_by(side: Side, path: &Path, item: &ImportItem) -> Result<Self, CopyError> {
        let (file, meta) = Self::open(side, path)?;
        let unlike = "It no longer holds what was imported.";
        if meta.len() as i64 != item.size {
            return Err(CopyError::Origin(unlike.into()));
        }
        let modified_at = modified_text(&meta).map_err(reading(side))?;
        Ok(Self { side, path: path.to_path_buf(), file, size: item.size, modified_at, unlike })
    }

    /// The path still names the file it named before, and so does the handle the bytes come from.
    fn check_times(&self, changed: &str) -> Result<(), CopyError> {
        for meta in [self.file.metadata(), std::fs::metadata(&self.path)] {
            let meta = meta.map_err(reading(self.side))?;
            let time = modified_text(&meta).map_err(reading(self.side))?;
            if meta.len() as i64 != self.size || time != self.modified_at {
                return Err(CopyError::Origin(changed.into()));
            }
        }
        Ok(())
    }

    /// Nothing happened to it while it was read.
    fn check(&self) -> Result<(), CopyError> {
        if device::is_being_written(&self.path).map_err(reading(self.side))? {
            return Err(CopyError::Origin("Another program is writing to the file.".into()));
        }
        self.check_times(CHANGED_DURING)
    }

    fn modified(&self) -> io::Result<std::time::SystemTime> {
        self.file.metadata()?.modified()
    }

    /// Send the whole file to `out`, which is on `to`; returns the hash of what was read.
    fn stream(
        &mut self,
        out: &mut (impl Write + Send),
        to: Side,
        cancel: &AtomicBool,
        on_bytes: &mut dyn FnMut(u64),
    ) -> Result<String, CopyError> {
        self.file.rewind().map_err(reading(self.side))?;
        let (hash, bytes) = pump(&mut self.file, out, (self.side, to), &self.path, cancel, on_bytes)?;
        if bytes as i64 != self.size {
            return Err(CopyError::Origin(CHANGED_DURING.into()));
        }
        Ok(hash)
    }
}

/// Copy `from` to `to`, reading the next buffer while the last is written. The hash is taken of each buffer before it
/// is handed over, so damage on the way out, in memory included, shows when the copy is read back.
fn pump(
    from: &mut impl Read,
    to: &mut (impl Write + Send),
    (read_side, written_side): (Side, Side),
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
                Err(e) => break Err(reading(read_side)(e)),
            };
            hasher.update(&buffer[..n]);
            total += n as u64;
            if let Err(e) = fault!(TempWrite, path) {
                break Err(writing(written_side)(e));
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
            Ok(Err(e)) => Err(writing(written_side)(e)),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

// ---- the library or the second folder ----

/// The folder an item goes to, there and safe to write in.
struct Folder {
    path: PathBuf,
    /// Relative to the library or the second folder, `/` separators.
    rel: String,
    /// The planned file name.
    name: String,
    temp: PathBuf,
}

impl Folder {
    fn prepare(job: &Job<'_>, item: &ImportItem) -> Result<Self, CopyError> {
        let (side, root) = job.to();
        let planned = if side == Side::Second { second_rel(item) } else { item.dest_rel.as_deref() };
        let (rel, name) = planned
            .and_then(split_checked)
            .ok_or_else(|| CopyError::File("The file has no place in the library.".into()))?;
        // The folder itself is never created: a drive that is gone must not grow a new library on the disk below.
        root.check().map_err(|error| CopyError::Io { side, doing: "The folder is not there", error })?;
        let path = below(&root.path, rel);
        let segments: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
        let mut at = root.path.clone();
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
                Err(e) => return Err(writing(side)(e)),
            }
        }
        // A link in there could lead into the source; new folders below `at` cannot be links.
        if plan::is_within(&at, &job.source.path) {
            return Err(CopyError::File(format!("{} leads into the source folder.", at.display())));
        }
        if side == Side::Second && plan::is_within(&at, &job.library.path) {
            return Err(CopyError::File(format!("{} leads into the library.", at.display())));
        }
        for segment in &segments[segments.len() - missing..] {
            let next = at.join(segment);
            // One level at a time: with the library gone this fails, where `create_dir_all` would build it anew.
            match std::fs::create_dir(&next) {
                Ok(()) => device::sync_dir(&at),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && next.is_dir() => {}
                Err(e) => return Err(writing(side)(e)),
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
    /// Another file, a folder, a link, or the source file or the library's copy itself under a second name.
    Other,
}

fn occupant(job: &Job<'_>, path: &Path, item: &ImportItem) -> Result<Occupant, CopyError> {
    let side = job.to().0;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Occupant::None),
        Err(e) => return Err(writing(side)(e)),
    };
    if !meta.is_file() || meta.len() as i64 != item.size {
        return Ok(Occupant::Other);
    }
    // One file under two names is one copy, not two.
    let mut others = if side == Side::Second { library_files(job, item)? } else { Vec::new() };
    others.push(PathBuf::from(&item.source_path));
    let own = device::identity(path);
    if own.is_some() && others.iter().any(|other| device::identity(other) == own) {
        return Ok(Occupant::Other);
    }
    Ok(Occupant::SameSize)
}

/// Whether the file at `path`, where the copies go, has this hash. A file that cannot be read does not.
fn holds(job: &Job<'_>, path: &Path, hash: &str, cancel: &AtomicBool) -> Result<bool, CopyError> {
    match device::hash_from_drive(path, cancel) {
        Ok(Some(found)) => Ok(found == hash),
        Ok(None) => Err(CopyError::Cancelled),
        Err(e) if device::is_drive_failure(&e) => Err(writing(job.to().0)(e)),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "file in the way of an import copy could not be compared");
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
pub(super) mod tests {
    use super::*;

    thread_local! {
        /// Pretend another drive is mounted at this path.
        pub static ELSEWHERE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    fn run(from: &mut impl Read, to: &mut (impl Write + Send), cancel: &AtomicBool) -> Result<(String, u64), CopyError> {
        pump(from, to, (Side::Source, Side::Library), Path::new(""), cancel, &mut |_| {})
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
