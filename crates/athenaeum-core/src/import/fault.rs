//! Faults a test puts into a copy running on its own thread.

use std::cell::RefCell;
use std::io;
use std::path::Path;

/// Where the copy asks. An `Err` stands for the system's own error at that place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Point {
    /// Before each read of the source, or of the library's file for a second copy.
    SourceRead,
    TempCreated,
    /// Before each buffer is handed to the writer.
    TempWrite,
    /// The copy is on the drive and closed, and has not been read back.
    Flushed,
    /// The copy was read back and is right.
    Hashed,
    VerifiedStored,
    /// Before the hard link; an `Err` is a file system without them.
    HardLink,
    /// The real name exists, and so does the temp name.
    Published,
    /// Only the real name is left.
    Unlinked,
    /// The last step before `placed` is stored.
    BeforePlaced,
    /// Before each file; the path is the one it is read from.
    BetweenFiles,
    /// Every library copy is made, and no second one is begun.
    LibraryDone,
    /// The second copies are made, and nothing is cataloged.
    SecondDone,
    /// The scanner has the files in the catalog, and no item knows its row yet.
    ListScanned,
    /// Every item knows its row; the follow-up has not begun.
    CatalogStored,
    /// The lights joined the sets that were there.
    Joined,
    /// The other lights are in sets of their own.
    Grouped,
    /// After each set whose calibration was matched.
    SetMatched,
    /// After each set that was analyzed.
    SetAnalyzed,
}

type Hook = Box<dyn FnMut(Point, &Path) -> io::Result<()>>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

pub(crate) fn hit(point: Point, path: &Path) -> io::Result<()> {
    HOOK.with(|hook| match hook.borrow_mut().as_mut() {
        Some(hook) => hook(point, path),
        None => Ok(()),
    })
}

/// The hook stays until this is dropped.
#[must_use]
pub(crate) struct Installed;

pub(crate) fn install(hook: impl FnMut(Point, &Path) -> io::Result<()> + 'static) -> Installed {
    HOOK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    Installed
}

impl Drop for Installed {
    fn drop(&mut self) {
        HOOK.with(|h| *h.borrow_mut() = None);
    }
}
