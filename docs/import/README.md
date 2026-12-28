# Import

Copies a night's frames from a card, drive or folder into the library, checks every byte, and catalogs them. The
contract, with every rule of the plan and the copy, is `docs/design/2026-12-21-import.md`; this page says how the running
app uses it.

| Part | Where |
| ---- | ---- |
| Commands | `athenaeum-core/src/api/import.rs`; hosts `commands/import.rs`, `routes/import.rs` |
| Logic | `athenaeum-core/src/import/`: `plan` (read, classify, edit), `run` and `copy`, `catalog`, `follow_up`, `active` (who is running), `db` |
| Wire types | `import/models.rs`, generated to `src/types/import.ts` |

## How a command becomes work

`scan_import_source`, `start_import` and `resume_import` claim the catalog (`import::active`, one import at a time, a
second is a 409), store the new state, read the row they answer with, and only then start the worker. So a
`list_imports` right after shows the new state. The worker is a thread named `import-<run id>`. When its work ends, in
this order: the end is in the row, the claim is dropped, `import-complete` is sent. Whoever hears the event may start the
next import at once.
After a copy the worker then starts the content index, as a scan the user starts does.

`cancel_import` depends on the run:

| The run | What happens |
| ---- | ---- |
| is being worked on | the flag is set; the worker ends it, with `import-complete` |
| never started (`ready`, or a source read nobody is on) | ends as `cancelled` at once, with `import-complete` |
| stopped part-way, also for its second copies | a worker finishes what was placed (catalog, follow-up) and ends it as `cancelled` |
| is `cancelled` | nothing |
| is `done` or `failed` | refused, 409 |

`import-progress` comes at most about ten times a second, also while the source is read, where the reader reports every
file from many threads: `ScanMeter` thins those and never counts backwards within a step. `step` (`listing`, `reading`,
`comparing`) is set while `scanning` only.

## Second copies and past imports

The contract's section "The second copy" has the rules. What to know when working on it:

- `run::copies` is both phases; `copy::Side` says which folder an I/O error belongs to, and `run::judge` makes a bad file
  or the end of the phase of it. `CopyEnd::SecondInterrupted` is the one end after which the run goes on to the catalog.
- **"Only second copies are left"** is asked in two ways. `db::needs_library` (nothing to copy, nothing placed and not
  cataloged) decides whether a resume may be refused for the second folder, holds the scan root and checks the library's
  rules. `counts.toCatalog == 0` decides whether the catalog and the follow-up are left out.
- **The list of past imports is `list_imports`**, one row per run that ever copied something. All counts come from one
  grouped query over `idx_import_items_counts`; a test lists 500 runs with 100 000 items in under 2 s.
- **On screen** the past imports are `/import?past` (the list) and `/import?past=<id>` (one of them). The page below stays
  mounted, so a review with its ticks and open groups is as it was left. While an import runs a past one can only be
  looked at: there is one import at a time.
- **"The card is no longer needed"** is only said when `counts.copied` is `counts.selected`, read after the library phase
  ended: `useImportRun` reads the runs again at the first progress event with `place: "second"`.

## Rules that bite

- **Never `spawn_blocking` for the worker.** A quitting host waits for those without end. A thread is simply gone.
- **The cancel flag is not set at quit.** That would end the run as `cancelled` and it could not go on. A quit is like a
  power cut: SQLite drops the unfinished transaction, the row keeps its active state, which without a worker reads as
  `interrupted`, and `resume_import` goes on and removes its own temp file. Nothing runs by itself at the next start.
- **A panic in the worker** is logged, its text goes into the row's `error`, the run becomes `interrupted` and
  `import-complete` is still sent. A broken-off source read cannot be resumed; the next read deletes it.
- **Reads that show a run's state go through `steady`.** The row and the set of running imports are two reads; a worker
  that ends between them would make its run look interrupted.
- **Paths are checked with their links resolved** (`check_path`), a missing one by its nearest existing folder, and `..`
  below that is refused. A path on a drive letter without a drive is judged as it is written, or a run whose card is
  away could not be resumed. A stored run is checked again on edit, options, start, resume, giving up and preview, because
  the allowed roots may have changed. `list_imports` and `get_import_plan` still show such a run.
- **`cancel_import` answers `null` on the web**, not an empty body: `httpApi.invoke` reads every answer as JSON.
- **The preview** takes a run and an item, never a path. It goes through the blink viewer's renderer and memory cache and
  writes no file. `PREVIEW_GATE` lets one render at a time; it is taken before the host's image permit. Files over 1 GiB
  are refused.

## Saved options

`set_import_options` stores the whole `ImportOptions` under the setting `import.options`, with or without a run; an edit
of a run stores nothing. `scan_import_source` starts from it, and its `libraryPath` goes before the saved one. A stored
text that does not decode is logged and the defaults are used.

## Quitting

Neither host waits for the worker. Tried with the web host in the middle of a copy: Ctrl-C ended it in 0.02 s, a killed
process likewise; the catalog passed `integrity_check`, the run read as `interrupted`, and a resume copied the rest. The
web host's own shutdown waits until every open event stream (a browser tab with the app) is closed, import or not; an
import goes on in that time and may finish.

The desktop app's exit path does not know the worker either. Tried on Windows with 120 frames (3.4 GB) and a second folder:
the window closed at the 37th library copy and again at the 47th second copy. The process was gone within 0.1 s each time,
one temp file was left and no half file under a real name; the next start offered Resume, the last leg ran without the
card, and all three trees had the same hashes.

## Not proven

- A second drive that is really pulled out. Tried with a `subst` letter unmapped at the tenth of 48 second copies, with
  the card gone at the resume: all three trees had the same hashes and the catalog was written once. The app stores a
  `subst` path as the folder behind it, so the letter was put into the run's row by hand. A drive that hangs instead of
  failing was not tried.
- A preview from a slow card while the same card is copied: the two compete for it.
