# This fork

A fork of [Athenaeum](https://github.com/eg013ra1n/athenaeum). It adds an import feature
(`docs/design/2026-12-21-import.md`) and is installed beside the normal Athenaeum on the same computer. The two share
no catalog, settings, cache, credentials or installer entry.

## What differs from upstream

| What | Upstream | Here | Where |
| ---- | ---- | ---- | ---- |
| Identifier (data folder, cache, credentials) | `com.vsharifov.athenaeum` | `com.masslessparticle.athenaeum`, debug builds `.dev` | `tauri.conf.json`, `athenaeum-core/src/paths.rs`, and the copies `athenaeum-core/tests/fork_identity.rs` lists |
| Product name and window title | `Athenaeum` | `Athenaeum Fork` | `tauri.conf.json`, the uninstall scripts |
| Program file | `athenaeum-tauri` | `athenaeum-fork` when installed | `mainBinaryName` in `tauri.conf.json` |
| Updates | on | off | `UPDATES_ENABLED` in `athenaeum-core/src/updates/mod.rs` |
| Signed updater files at build | on | off, so a local build needs no signing key | `createUpdaterArtifacts` in `tauri.conf.json` |
| Entry in an assistant's configuration | `athenaeum`, `athenaeum-dev` | `athenaeum-fork`, `athenaeum-fork-dev` | `client_entry_name` in `athenaeum-core/src/mcp/mod.rs` |
| `npm run dev:db-refresh` | copies release to dev | copies the normal Athenaeum's catalog to this fork's `.dev` folder, links nothing | `scripts/dev-db-refresh.mjs` |

Installers take the install folder, the uninstall entry and the MSI upgrade code from the product name. The Windows
setup program closes any running program with the main program's file name, so that name differs too.

Still upstream's, on purpose: the project hub and its relays, the star catalog downloads, the Docker image names, the
crate names, the `ATH_*` header cards and the name inside the app. Not changed and not safe to install beside upstream's:
Perseus (`com.vsharifov.perseus`), and a Linux package that carries the assistant bridge (`/usr/bin/athenaeum-mcp`).
The GitLab release pipeline still expects upstream's names.

**Updates off.** The app sends no update request, so upstream counts no installation of it. The About page and Settings
say that updates are off. Upstream's update code and its tests stay in place behind the switch. The frontend reads the
switch from `src/types/fork.ts`, which `ts_contract` generates from the Rust constant.

## Merge upstream

```bash
git remote add upstream https://github.com/eg013ra1n/athenaeum.git   # once
git fetch upstream
git merge upstream/main
git submodule update --init --recursive
cargo test -p athenaeum-core --test fork_identity --test ts_contract
```

Keep this fork's side for the rows above. `fork_identity` fails when a merge brings back upstream's identifier or adds
a new file that names it. After a merge that changes a Rust type, regenerate the TypeScript:
`TS_RS_WRITE=1 cargo test -p athenaeum-core --test ts_contract`.

## Run it on Windows

Install once:

- Rust, through [rustup](https://rustup.rs)
- Visual Studio 2022 Build Tools with the "Desktop development with C++" workload
- Node.js 24 or later

Then, in the checkout:

```bash
git submodule update --init --recursive
npm ci
npm run tauri dev
```

The debug app keeps its catalog in `%APPDATA%\com.masslessparticle.athenaeum.dev`. It starts empty.

To try it on a copy of your real catalog, close the debug app and run `npm run dev:db-refresh`. It reads the normal
Athenaeum's catalog, never writes to that folder, and replaces the debug catalog. The copy still names your real image
folders: deleting, archiving or moving files in the debug app acts on the real files.

Do not set `ATHENAEUM_APP_DATA_DIR` or `ATHENAEUM_DB_PATH` to the normal Athenaeum's folder.
