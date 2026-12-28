//! The import a process is working on: which run, and its cancel flag. Keyed by the catalog's database path, one at a
//! time per catalog. A run whose stored status is an active one and which is not here was interrupted.

use crate::api::ApiError;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

struct Entry {
    /// `None` between claiming the catalog and creating the run.
    run_id: Option<i64>,
    cancel: Arc<AtomicBool>,
}

static ACTIVE: LazyLock<Mutex<HashMap<PathBuf, Entry>>> = LazyLock::new(Default::default);

fn active() -> MutexGuard<'static, HashMap<PathBuf, Entry>> {
    ACTIVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The right to work on a catalog's imports. Dropping it, on whatever way out, a panic included, gives it back.
#[derive(Debug)]
pub struct ActiveImport {
    db_path: PathBuf,
    cancel: Arc<AtomicBool>,
}

/// Take the catalog for one import. Claim before [`super::plan::create_run`], which deletes runs nobody works on, and
/// name the run with [`ActiveImport::set_run`].
pub fn claim(db_path: &Path) -> Result<ActiveImport, ApiError> {
    let mut active = active();
    if active.contains_key(db_path) {
        return Err(ApiError::Conflict("Another import is running. Wait for it to finish, or cancel it.".into()));
    }
    let cancel = Arc::new(AtomicBool::new(false));
    active.insert(db_path.to_path_buf(), Entry { run_id: None, cancel: cancel.clone() });
    Ok(ActiveImport { db_path: db_path.to_path_buf(), cancel })
}

/// [`claim`] for a run that exists.
pub fn claim_run(db_path: &Path, run_id: i64) -> Result<ActiveImport, ApiError> {
    let claimed = claim(db_path)?;
    claimed.set_run(run_id);
    Ok(claimed)
}

/// The runs of a catalog a worker is on: none or one.
pub fn running(db_path: &Path) -> HashSet<i64> {
    active().get(db_path).and_then(|e| e.run_id).into_iter().collect()
}

/// Ask the worker on `run_id` to stop. `false` when there is none.
pub fn cancel(db_path: &Path, run_id: i64) -> bool {
    match active().get(db_path) {
        Some(entry) if entry.run_id == Some(run_id) => {
            entry.cancel.store(true, Ordering::SeqCst);
            true
        }
        _ => false,
    }
}

impl ActiveImport {
    pub fn set_run(&self, run_id: i64) {
        if let Some(entry) = active().get_mut(&self.db_path) {
            entry.run_id = Some(run_id);
        }
    }

    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }

    /// The same flag for a handle that outlives a borrow: `api::scan_roots::cancel_scan` on the root an import holds
    /// cancels the import.
    pub(super) fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
}

impl Drop for ActiveImport {
    fn drop(&mut self) {
        active().remove(&self.db_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_import_per_catalog_and_a_panic_gives_it_back() {
        let (a, b) = (Path::new("/active-test/a.db"), Path::new("/active-test/b.db"));
        let first = claim(a).unwrap();
        assert!(matches!(claim(a), Err(ApiError::Conflict(_))));
        assert_eq!(running(a), HashSet::new(), "claimed, no run yet");
        first.set_run(7);
        assert_eq!(running(a), HashSet::from([7]));
        // Another catalog has its own.
        let other = claim_run(b, 7).unwrap();

        assert!(!cancel(a, 8), "another run is not cancelled");
        assert!(cancel(a, 7));
        assert!(first.cancel_flag().load(Ordering::SeqCst));
        assert!(!other.cancel_flag().load(Ordering::SeqCst));
        drop(first);
        assert!(!cancel(a, 7));

        let panicked = std::panic::catch_unwind(|| {
            let _held = claim_run(a, 9).unwrap();
            panic!("the worker broke");
        });
        assert!(panicked.is_err());
        assert_eq!(running(a), HashSet::new());
        claim(a).unwrap();
    }
}
